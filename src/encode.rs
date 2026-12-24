use crate::{
    audio::{Mixer, RATE},
    video::{self, Feed, Overlay, Size},
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

mod audio_only;
pub use audio_only::{AudioFormat, AudioJob};

pub const CAP: u64 = 60_000_000;
const FPS: usize = 30;
pub fn folder() -> PathBuf {
    if cfg!(test) {
        return PathBuf::from("target/test-recordings");
    }
    let user = directories::UserDirs::new().expect("No home directory");
    user.video_dir()
        .map(Path::to_owned)
        .unwrap_or_else(|| user.home_dir().join("Videos"))
        .join("Screen Recorder")
}
pub fn binary() -> PathBuf {
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Ok(path) = std::env::current_exe() {
        for dir in path
            .ancestors()
            .skip(1)
            .take(if cfg!(test) { 2 } else { 1 })
        {
            let exe = dir.join(name);
            if exe.is_file() {
                return exe;
            }
        }
    }
    if cfg!(windows) {
        PathBuf::from("ffmpeg.exe")
    } else {
        PathBuf::from("ffmpeg")
    }
}
fn command() -> Command {
    let mut c = Command::new(binary());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-n"]);
    c
}
fn low_priority(c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000 | 0x4000);
    }
    c.args(["-threads", "2"]);
}
fn run(c: &mut Command) -> Result<String> {
    let o = c
        .output()
        .context("Could not launch FFmpeg. Check that it is installed next to the app.")?;
    ensure!(
        o.status.success(),
        "{}",
        String::from_utf8_lossy(&o.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}
// A blocked stdin write cannot check a deadline. Keep the child handle available
// to an independent watchdog, and continuously drain stderr with bounded memory.
struct Pipe {
    child: Arc<Mutex<Child>>,
    stdin: Option<ChildStdin>,
    errors: Option<thread::JoinHandle<Vec<u8>>>,
    writing: Arc<Mutex<Option<Instant>>>,
    shutdown: std::sync::mpsc::Sender<()>,
}
fn tail(mut stream: impl Read) -> Vec<u8> {
    let mut log = Vec::new();
    let mut buf = [0; 4096];
    while let Ok(n) = stream.read(&mut buf) {
        if n == 0 {
            break;
        }
        log.extend_from_slice(&buf[..n]);
        let trim = log.len().saturating_sub(8192);
        log.drain(..trim);
    }
    log
}
impl Pipe {
    fn new(c: &mut Command) -> Result<Self> {
        Self::open(c, Duration::from_secs(2))
    }
    fn open(c: &mut Command, timeout: Duration) -> Result<Self> {
        let mut process = c
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("Cannot start encoder")?;
        let stdin = process.stdin.take();
        let stderr = process.stderr.take().unwrap();
        let errors = Some(thread::spawn(move || tail(stderr)));
        let child = Arc::new(Mutex::new(process));
        let writing = Arc::new(Mutex::new(None::<Instant>));
        let (shutdown, done) = std::sync::mpsc::channel();
        let (timer, handle) = (writing.clone(), child.clone());
        thread::spawn(move || {
            while done.recv_timeout(Duration::from_millis(100))
                == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            {
                if timer.lock().unwrap().is_some_and(|t| t.elapsed() > timeout) {
                    let _ = handle.lock().unwrap().kill();
                    break;
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            errors,
            writing,
            shutdown,
        })
    }
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        *self.writing.lock().unwrap() = Some(Instant::now());
        let result = self
            .stdin
            .as_mut()
            .context("Encoder already closed")?
            .write_all(bytes);
        *self.writing.lock().unwrap() = None;
        if let Err(e) = result {
            self.close()?;
            return Err(e.into());
        }
        Ok(())
    }
    fn close(&mut self) -> Result<()> {
        if self.stdin.take().is_none() {
            return Ok(());
        }
        *self.writing.lock().unwrap() = Some(Instant::now());
        let status = loop {
            if let Some(status) = self.child.lock().unwrap().try_wait()? {
                break status;
            }
            thread::sleep(Duration::from_millis(10));
        };
        let _ = self.shutdown.send(());
        let errors = self.errors.take().unwrap().join().unwrap_or_default();
        ensure!(
            status.success(),
            "Encoder exited ({status}) or timed out. {}",
            String::from_utf8_lossy(&errors).trim()
        );
        Ok(())
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn codec(c: &mut Command, encoder: &str) {
    c.args(["-c:v", encoder, "-g", "60", "-b:v", "6000k"]);
    match encoder {
        "libx264" => {
            c.args([
                "-preset", "veryfast", "-crf", "21", "-threads", "4", "-pix_fmt", "yuv420p",
            ]);
        }
        "h264_mf" => {
            c.args(["-hw_encoding", "1", "-pix_fmt", "nv12"]);
        }
        "h264_vaapi" => {
            c.args(["-vf", "format=nv12,hwupload"]);
        }
        _ => {
            c.args(["-pix_fmt", "yuv420p"]);
        }
    }
}
fn input(c: &mut Command, enc: &str) {
    if enc == "h264_vaapi" {
        c.args(["-vaapi_device", "/dev/dri/renderD128"]);
    }
}
pub fn choose_encoder(size: Size) -> String {
    let options: &[&str] = if cfg!(windows) {
        &["h264_nvenc", "h264_qsv", "h264_amf", "h264_mf"]
    } else if cfg!(target_os = "macos") {
        &["h264_videotoolbox"]
    } else {
        &["h264_vaapi", "h264_nvenc"]
    };
    for enc in options {
        let mut test = command();
        input(&mut test, enc);
        test.args([
            "-f",
            "lavfi",
            "-i",
            &format!("color=size={}x{}:rate=30", size.0, size.1),
            "-frames:v",
            "2",
        ]);
        codec(&mut test, enc);
        test.args(["-bf", "0"]);
        if Pipe::new(test.args(["-f", "null", "-"]))
            .and_then(|mut probe| probe.close())
            .is_ok()
        {
            return enc.to_string();
        }
    }
    "libx264".into()
}
pub struct Job {
    pub status: Arc<Mutex<String>>,
    pub display: Feed,
    pub camera: Option<Feed>,
    pub overlay: Overlay,
    pub mixer: Mixer,
    pub stop: Arc<AtomicBool>,
    pub size: Size,
    pub encoder: String,
    pub dir: PathBuf,
}
pub struct Saved {
    pub path: PathBuf,
    pub video_frames: Option<usize>,
    pub note: Option<String>,
    pub partial: bool,
}

fn reserve(dir: &Path, extension: &str) -> Result<(PathBuf, PathBuf)> {
    fs::create_dir_all(dir)?;
    let base = chrono::Local::now().format("%Y-%m-%d %H-%M-%S");
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{base}")
        } else {
            format!("{base} ({i})")
        };
        let original = dir.join(format!("{name}.{extension}"));
        let tmp = dir.join(format!(".{name}.recording"));
        if original.exists() {
            continue;
        }
        match fs::create_dir(&tmp) {
            Ok(()) => return Ok((original, tmp)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("Cannot create a unique recording")
}

fn video_pipe(tmp: &Path, size: Size, encoder: &str, prefix: &str) -> Result<Pipe> {
    let mut cmd = command();
    input(&mut cmd, encoder);
    cmd.args([
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgba",
        "-video_size",
        &format!("{}x{}", size.0, size.1),
        "-framerate",
        "30",
        "-i",
        "pipe:0",
    ]);
    codec(&mut cmd, encoder);
    // Each minute is independently playable. Fragment the active segment too,
    // so a hard crash only puts the unfinished GOP at risk.
    Pipe::new(
        cmd.args([
            "-bf",
            "0",
            "-f",
            "segment",
            "-segment_time",
            "60",
            "-reset_timestamps",
            "1",
            "-segment_format_options",
            "movflags=+frag_keyframe+empty_moov+default_base_moof:flush_packets=1",
            "-flush_packets",
            "1",
        ])
        .arg(tmp.join(format!("{prefix}-%06d.mp4"))),
    )
}

fn audio_pipe(path: &Path, format: AudioFormat) -> Result<Pipe> {
    let mut cmd = command();
    cmd.args([
        "-f",
        "s16le",
        "-ar",
        &RATE.to_string(),
        "-ac",
        "2",
        "-i",
        "pipe:0",
    ]);
    match format {
        // Keep a recoverable AAC stream until the final M4A or MP4 is ready.
        AudioFormat::M4a => cmd.args(["-c:a", "aac", "-b:a", "160k", "-f", "adts"]),
        AudioFormat::Mp3 => cmd.args(["-c:a", "libmp3lame", "-b:a", "160k"]),
        AudioFormat::Wav => cmd.args(["-c:a", "pcm_s16le", "-rf64", "auto"]),
    };
    Pipe::new(cmd.arg(path))
}

fn audio_note(mixer: &Mixer) -> Option<String> {
    let mut glitches = 0;
    let mut interrupted = false;
    for track in mixer.tracks() {
        let (lost, n) = track.interrupted();
        interrupted |= lost;
        glitches += n;
    }
    let msg = if interrupted {
        "An audio device was unavailable. Missing samples were replaced with silence.".to_string()
    } else if glitches > 0 {
        format!(
            "Recovered from {glitches} audio buffer interruption(s). Short gaps may be audible."
        )
    } else {
        return None;
    };
    crate::diagnostic(&msg);
    Some(msg)
}

fn frame_count(progress: &str) -> Result<usize> {
    progress
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("frame=")?.trim().parse().ok())
        .context("Cannot count video frames")
}

// Remux only the interrupted tail. Previously closed segments are immutable.
fn playlist(tmp: &Path, prefix: &str, interrupted: bool) -> Result<Option<PathBuf>> {
    let mut parts = Vec::new();
    for i in 0.. {
        let name = format!("{prefix}-{i:06}.mp4");
        if !tmp.join(&name).is_file() {
            break;
        }
        parts.push(name);
    }
    if interrupted {
        if let Some(tail) = parts.pop() {
            let fixed = format!("{prefix}-recovered.mp4");
            let result = run(command()
                .arg("-i")
                .arg(tmp.join(&tail))
                .args(["-c:v", "copy", "-progress", "pipe:1"])
                .arg(tmp.join(&fixed)))
            .and_then(|text| frame_count(&text));
            if result.is_ok_and(|n| n > 0) {
                parts.push(fixed);
            }
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    let path = tmp.join(format!("{prefix}.ffconcat"));
    fs::write(
        &path,
        parts
            .iter()
            .map(|name| format!("file '{name}'\n"))
            .collect::<String>(),
    )?;
    Ok(Some(path))
}

struct Assembled {
    path: PathBuf,
    frames: usize,
    audio_rejected: bool,
}

fn assemble(
    tmp: &Path,
    switched: Option<usize>,
    failed: bool,
    audio: Option<&Path>,
    frames: usize,
) -> Result<Assembled> {
    let first = playlist(tmp, "video", switched.is_some() || failed)?;
    let second = if switched.is_some() {
        playlist(tmp, "retry", failed)?
    } else {
        None
    };
    let last = second
        .as_ref()
        .or(first.as_ref())
        .context("No playable video segment survived")?;
    // The failed encoder may have accepted more input than made it to disk.
    // Count packets in its repaired playlist, retaining the original switch
    // point when a software segment survived. Never let a shorter audio track
    // determine how many usable video frames are kept.
    let frames = if failed {
        let progress = run(command().args(["-f", "concat", "-i"]).arg(last).args([
            "-map",
            "0:v",
            "-c:v",
            "copy",
            "-progress",
            "pipe:1",
            "-f",
            "null",
            "-",
        ]))?;
        let prefix = if second.is_some() {
            switched.unwrap_or(0)
        } else {
            0
        };
        prefix + frame_count(&progress)?
    } else {
        frames
    };
    // Build the playlists only once. A second attempt must not overwrite or
    // omit the repaired tail of an interrupted encoder.
    let output = tmp.join("completed.mp4");
    let render = |sound: Option<&Path>, dest: &Path| {
        mux_parts(
            first.as_deref(),
            second.as_deref(),
            switched,
            failed,
            sound,
            frames,
            dest,
        )
    };
    match render(audio, &output) {
        Ok(count) => Ok(Assembled {
            path: output,
            frames: count,
            audio_rejected: false,
        }),
        Err(e) if audio.is_some() => {
            crate::diagnostic(&format!("Could not combine video and audio: {e:#}"));
            let silent = tmp.join("video-only.mp4");
            let count = render(None, &silent).context("Video-only recovery failed")?;
            Ok(Assembled {
                path: silent,
                frames: count,
                audio_rejected: true,
            })
        }
        Err(e) => Err(e),
    }
}

fn mux_parts(
    first: Option<&Path>,
    second: Option<&Path>,
    switched: Option<usize>,
    failed: bool,
    audio: Option<&Path>,
    frames: usize,
    output: &Path,
) -> Result<usize> {
    let mut mux = command();
    let mut inputs = 0;
    for list in [&first, &second].into_iter().flatten() {
        mux.args(["-f", "concat", "-i"]).arg(list);
        inputs += 1;
    }
    if let Some(path) = audio {
        if failed {
            mux.args(["-t", &format!("{:.6}", frames as f64 / FPS as f64)]);
        }
        mux.arg("-i").arg(path);
    }
    if let (Some(offset), Some(_)) = (switched, &second) {
        // Normalize codec headers on a hardware/software boundary. Hold the
        // last surviving frame through the gap so the second part starts at
        // its original audio timestamp even when the last fragment was lost.
        let filter = if first.is_some() && offset > 0 {
            format!("[0:v]tpad=stop_mode=clone:stop={offset},trim=end_frame={offset},setsar=1[a];[1:v]setsar=1[b];[a][b]concat=n=2:v=1:a=0,settb=1/30,setpts=N[v]")
        } else {
            format!(
                "[{}:v]tpad=start_mode=clone:start={offset},settb=1/30,setpts=N[v]",
                inputs - 1
            )
        };
        mux.args(["-filter_complex", &filter, "-map", "[v]", "-r", "30"]);
        codec(&mut mux, "libx264");
    } else {
        mux.args(["-map", "0:v", "-c:v", "copy"]);
    }
    if audio.is_some() {
        mux.args([
            "-map",
            &format!("{inputs}:a"),
            "-c:a",
            "copy",
            "-bsf:a",
            "aac_adtstoasc",
        ]);
    }
    let progress = run(mux
        .args(["-movflags", "+faststart", "-progress", "pipe:1", "-nostats"])
        .arg(output))?;
    let count = frame_count(&progress)?;
    ensure!(
        count > 0 && count == frames,
        "Recovered {count} of {frames} frames"
    );
    Ok(count)
}

impl Job {
    pub fn record(self, started: impl FnOnce(Instant), finishing: impl FnOnce()) -> Result<Saved> {
        self.record_paced(started, finishing, |_, deadline, _| {
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            true
        })
    }

    fn record_paced(
        mut self,
        started: impl FnOnce(Instant),
        finishing: impl FnOnce(),
        mut pace: impl FnMut(usize, Instant, &Pipe) -> bool,
    ) -> Result<Saved> {
        let (path, tmp) = reserve(&self.dir, "mp4")?;
        let audio = tmp.join("sound.aac");
        let mut notes = Vec::<String>::new();
        let mut writer = video_pipe(&tmp, self.size, &self.encoder, "video")
            .or_else(|e| {
                if self.encoder == "libx264" {
                    return Err(e);
                }
                crate::diagnostic(&format!("Encoder start: {e:#}"));
                notes.push("Started with software encoding.".into());
                video_pipe(&tmp, self.size, "libx264", "video")
            })
            .context(
                "No video encoder could start. Check the bundled FFmpeg and available disk space.",
            )?;
        let mut sound = if self.mixer.tracks().len() == 0 {
            None
        } else {
            match audio_pipe(&audio, AudioFormat::M4a) {
                Ok(pipe) => Some(pipe),
                Err(e) => {
                    crate::diagnostic(&e.to_string());
                    notes.push("Audio encoder unavailable. Saved video only.".into());
                    *self.status.lock().unwrap() = "Recording without audio.".into();
                    None
                }
            }
        };
        for track in self.mixer.tracks() {
            track.reset_stats();
        }
        let mut webcam_gap = false;
        let start = Instant::now();
        started(start);
        let mut frames = 0;
        let mut audio_frames = 0;
        let mut last = None;
        let mut last_cam = None;
        let mut pixels = Vec::new();
        let mut until = None;
        let mut switched = None;
        let mut failed = false;
        let mut source_lost = false;
        let mut clear_notice = None;
        loop {
            if clear_notice.is_some_and(|at| Instant::now() >= at) {
                self.status.lock().unwrap().clear();
                clear_notice = None;
            }
            if until.is_none() {
                let issue = self.display.error();
                if self.stop.load(Ordering::Acquire) || issue.is_some() {
                    if let Some(msg) = issue {
                        source_lost = true;
                        notes.push(msg);
                    }
                    until =
                        Some(((start.elapsed().as_secs_f64() * FPS as f64).ceil() as usize).max(1));
                }
            }
            if until.is_some_and(|n| frames >= n) {
                break;
            }
            let deadline = start + Duration::from_secs_f64(frames as f64 / FPS as f64);
            if !pace(frames, deadline, &writer) {
                break;
            }
            let frame = self
                .display
                .latest()
                .context("No screen frames available")?;
            let cam = self.camera.as_ref().and_then(Feed::latest);
            webcam_gap |= self.camera.is_some() && cam.is_none();
            if last.as_ref().is_none_or(|prev| !Arc::ptr_eq(prev, &frame))
                || cam.is_some() != last_cam.is_some()
                || cam
                    .as_ref()
                    .zip(last_cam.as_ref())
                    .is_some_and(|(c, p)| !Arc::ptr_eq(p, c))
            {
                pixels = video::compose(&frame, cam.as_deref(), self.overlay, self.size)?;
                last = Some(frame);
                last_cam = cam;
            }
            let write = if deadline.elapsed() > Duration::from_secs(2) {
                Err(anyhow::anyhow!("Encoder fell behind"))
            } else {
                writer.send(&pixels)
            };
            if let Err(e) = write {
                crate::diagnostic(&format!("Video encoder at frame {frames}: {e:#}"));
                let _ = writer.close();
                if switched.is_some() {
                    failed = true;
                    break;
                }
                let prior = std::mem::replace(
                    &mut *self.status.lock().unwrap(),
                    "Restarting with software encoding…".into(),
                );
                switched = Some(frames);
                match video_pipe(&tmp, self.size, "libx264", "retry") {
                    Ok(next) => writer = next,
                    Err(e) => {
                        crate::diagnostic(&e.to_string());
                        failed = true;
                        break;
                    }
                }
                // Account for time spent waiting on the failed process.
                frames = frames.max((start.elapsed().as_secs_f64() * FPS as f64) as usize);
                switched = Some(frames);
                if prior.is_empty() {
                    *self.status.lock().unwrap() = "Recording with software encoding.".into();
                    clear_notice = Some(Instant::now() + Duration::from_secs(5));
                } else {
                    *self.status.lock().unwrap() = prior;
                }
                notes.push(
                    "Video encoding restarted. The picture may pause briefly at the interruption."
                        .into(),
                );
                continue;
            }
            frames += 1;
            if let Some(s) = &mut sound {
                if let Err(e) = send_audio(
                    s,
                    &mut self.mixer,
                    start,
                    &mut audio_frames,
                    frames.saturating_sub(3),
                ) {
                    crate::diagnostic(&format!("Audio encoder: {e:#}"));
                    clear_notice = None;
                    notes.push("Audio encoding stopped early. Video continued.".into());
                    *self.status.lock().unwrap() =
                        "Audio encoding interrupted. Video continues.".into();
                    sound = None;
                }
            }
        }
        finishing();
        if let Some(s) = &mut sound {
            if let Err(e) = send_audio(s, &mut self.mixer, start, &mut audio_frames, frames)
                .and_then(|_| s.send(&self.mixer.finish()))
                .and_then(|_| s.close())
            {
                crate::diagnostic(&format!("Audio close: {e:#}"));
                notes.push("Audio may end early.".into());
            }
        }
        if let Err(e) = writer.close() {
            crate::diagnostic(&format!("Video close: {e:#}"));
            failed = true;
        }
        if failed {
            notes.push("Video encoder stopped. Saved the recoverable portion.".into());
        }
        if webcam_gap {
            notes.push("Webcam was unavailable for part of the recording.".into());
        }
        notes.extend(audio_note(&self.mixer));
        let sound_file = fs::metadata(&audio)
            .is_ok_and(|m| m.len() > 0)
            .then_some(audio.as_path());
        let result = assemble(&tmp, switched, failed, sound_file, frames).with_context(|| {
            format!(
                "Could not finalize the recording. Recovery files are in {}",
                tmp.display()
            )
        })?;
        ensure!(
            fs::metadata(&result.path)?.len() > 0 && !path.exists(),
            "Could not publish video"
        );
        fs::rename(result.path, &path)?;
        if result.audio_rejected {
            notes.push(format!(
                "Saved video without audio. The original audio and segments are in {}",
                tmp.display()
            ));
        } else if sound.is_some() && sound_file.is_none() {
            notes.push("No audio was written. Saved video only.".into());
        }
        // Only delete files produced by this job. Keep failed fragments for manual recovery.
        if !failed && !result.audio_rejected {
            for entry in fs::read_dir(&tmp).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name == "sound.aac"
                    || name == "video.ffconcat"
                    || name == "retry.ffconcat"
                    || (name.ends_with(".mp4")
                        && (name.starts_with("video-") || name.starts_with("retry-")))
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
            let _ = fs::remove_dir(tmp);
        }
        Ok(Saved {
            path,
            video_frames: Some(result.frames),
            note: (!notes.is_empty()).then(|| notes.join("\n")),
            partial: failed || source_lost,
        })
    }
}

fn send_audio(
    pipe: &mut Pipe,
    mixer: &mut Mixer,
    start: Instant,
    offset: &mut usize,
    end: usize,
) -> Result<()> {
    while *offset < end {
        pipe.send(&mixer.pcm(start, *offset * (RATE / FPS), RATE / FPS))?;
        *offset += 1;
    }
    Ok(())
}

fn verify(path: &Path) -> Result<usize> {
    let mut probe = command();
    low_priority(&mut probe);
    let info = run(probe.args(["-xerror", "-i"]).arg(path).args([
        "-map",
        "0:v:0",
        "-map",
        "0:a?",
        "-fps_mode",
        "passthrough",
        "-progress",
        "pipe:1",
        "-nostats",
        "-f",
        "null",
        "-",
    ]))?;
    frame_count(&info).context("Cannot verify playback")
}

pub fn share(path: &Path, frames: usize) -> Result<Vec<PathBuf>> {
    let name = path.file_stem().unwrap().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.converting"));
    fs::create_dir(&tmp)?;
    let compressed = tmp.join("compressed.mp4");
    let mut c = command();
    low_priority(&mut c);
    // Preserve portrait screens. Closed two-second GOPs allow a later lossless split.
    let scale = concat!(
        "scale=w='if(gte(iw,ih),min(1280,iw),min(720,iw))':",
        "h='if(gte(iw,ih),min(720,ih),min(1280,ih))':",
        "force_original_aspect_ratio=decrease:force_divisible_by=2"
    );
    c.arg("-i")
        .arg(path)
        .args([
            "-vf", scale, "-c:v", "libx264", "-threads", "2", "-pix_fmt", "yuv420p",
        ])
        .args([
            "-preset", "veryfast", "-crf", "21", "-maxrate", "1450k", "-bufsize", "2900k",
        ])
        .args([
            "-g",
            "60",
            "-flags",
            "+cgop",
            "-sc_threshold",
            "0",
            "-bf",
            "0",
        ])
        .args([
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-movflags",
            "+faststart",
        ])
        .arg(&compressed);
    run(&mut c)?;
    let files = if fs::metadata(&compressed)?.len() < CAP {
        vec![compressed.clone()]
    } else {
        split(&tmp, &compressed, 280)?
    };
    let mut total = 0;
    let mut paths = Vec::new();
    for (i, file) in files.iter().enumerate() {
        let n = verify(file)?;
        ensure!(n > 0, "A clip was empty");
        total += n;
        let suffix = if files.len() == 1 {
            String::new()
        } else {
            format!(" {:02}", i + 1)
        };
        let dest = path.with_file_name(format!("{name} - Share{suffix}.mp4"));
        ensure!(!dest.exists(), "A file with the same name exists");
        paths.push(dest);
    }
    ensure!(
        total == frames,
        "Share clips contain {total} of {frames} frames"
    );
    for (src, dest) in files.iter().zip(&paths) {
        fs::rename(src, dest)?
    }
    if compressed.exists() {
        fs::remove_file(compressed)?
    }
    let _ = fs::remove_dir(tmp);
    Ok(paths)
}

fn split(tmp: &Path, compressed: &Path, mut duration: usize) -> Result<Vec<PathBuf>> {
    loop {
        let mut c = command();
        low_priority(&mut c);
        c.current_dir(tmp)
            .arg("-i")
            .arg(compressed)
            .args([
                "-c",
                "copy",
                "-f",
                "segment",
                "-segment_time",
                &duration.to_string(),
            ])
            .args(["-segment_time_delta", "0.04", "-reset_timestamps", "1"])
            .args([
                "-segment_format_options",
                "movflags=+faststart",
                "part-%06d.mp4",
            ]);
        run(&mut c)?;
        let mut files = fs::read_dir(tmp)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .is_some_and(|f| f.to_string_lossy().starts_with("part-"))
            })
            .collect::<Vec<_>>();
        files.sort();
        ensure!(!files.is_empty(), "No clips produced");
        if files
            .iter()
            .all(|p| fs::metadata(p).is_ok_and(|m| m.len() < CAP))
        {
            return Ok(files);
        }
        ensure!(duration > 2, "Cannot fit a clip within the requested size");
        for file in files {
            fs::remove_file(file)?
        }
        duration = (duration / 2).max(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn synthetic_job() -> Job {
        let display = Feed::default();
        display.push((96, 64), [45, 68, 194, 255].repeat(96 * 64));
        Job {
            display,
            camera: None,
            status: Default::default(),
            overlay: Default::default(),
            mixer: Mixer::tone(),
            stop: Default::default(),
            size: (96, 64),
            encoder: "libx264".into(),
            dir: std::env::current_dir()
                .unwrap()
                .join("target/test-recordings"),
        }
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn echo_filtered_recording_and_share_keep_the_final_syllable() -> Result<()> {
        use crate::audio::Track;
        let mut job = synthetic_job();
        let (computer, mic) = (Track::new(), Track::new());
        // Set the computer slider to zero so we can measure only the cleaned
        // mic in the files. The reference must still drive cancellation.
        job.mixer = Mixer::new(Some((computer.clone(), 0.)), Some((mic.clone(), 1.)));
        let mut previous = [0f32; RATE / FPS];
        let mut seed = 42u32;
        let saved = job.record_paced(
            |_| {},
            || {},
            |n, deadline, _| {
                if n == 151 {
                    return false;
                }
                let end = deadline + Duration::from_secs_f64(1. / FPS as f64);
                let mut capture = previous.map(|v| v * 0.4);
                if n == 150 {
                    // This pulse falls entirely in the filter's buffered tail.
                    for (i, sample) in capture.iter_mut().rev().take(400).enumerate() {
                        *sample += (i as f32 * 0.09).sin() * 0.5;
                    }
                }
                for v in &mut previous {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *v = (seed as i32 as f32 / i32::MAX as f32) * 0.3;
                }
                computer.receive_at(&previous, 1, RATE as u32, end);
                mic.receive_at(&capture, 1, RATE as u32, end);
                true
            },
        )?;
        assert_eq!(saved.video_frames, Some(151));
        assert!(saved.note.is_none());
        let clips = share(&saved.path, saved.video_frames.unwrap())?;
        assert_eq!(clips.len(), 1);
        for video in [&saved.path, &clips[0]] {
            let decoded = command()
                .arg("-i")
                .arg(video)
                .args(["-vn", "-ar", "48000", "-ac", "1", "-f", "s16le", "-"])
                .output()?;
            assert!(decoded.status.success());
            let samples: Vec<_> = decoded
                .stdout
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| i16::from_le_bytes(*p) as f32 / 32768.)
                .collect();
            let power = samples[3 * RATE..4 * RATE]
                .iter()
                .map(|s| s * s)
                .sum::<f32>()
                / RATE as f32;
            assert!(power.sqrt() < 0.022, "Echo leaked through in {video:?}");
            let pulse = samples
                .iter()
                .rposition(|s| s.abs() > 0.15)
                .context("Missing tail")?;
            // Allow for priming by the original and share AAC encoders.
            assert!(pulse.abs_diff(151 * RATE / FPS) <= 2048);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn short_audio_cannot_truncate_recovered_video() -> Result<()> {
        let job = synthetic_job();
        let (_, tmp) = reserve(&job.dir, "mp4")?;
        let mut video = video_pipe(&tmp, job.size, &job.encoder, "video")?;
        let picture = job.display.latest().unwrap();
        for _ in 0..90 {
            video.send(&picture.data)?;
        }
        video.close()?;
        let path = tmp.join("sound.aac");
        let mut audio = audio_pipe(&path, AudioFormat::M4a)?;
        audio.send(&vec![0; RATE * 4 / 2])?;
        audio.close()?;
        let recovered = assemble(&tmp, None, true, Some(&path), 90)?;
        assert_eq!(verify(&recovered.path)?, 90);
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn damaged_audio_preserves_all_video() -> Result<()> {
        let job = synthetic_job();
        let (_, tmp) = reserve(&job.dir, "mp4")?;
        let mut pipe = video_pipe(&tmp, job.size, &job.encoder, "video")?;
        let picture = job.display.latest().unwrap();
        for _ in 0..60 {
            pipe.send(&picture.data)?;
        }
        pipe.close()?;
        let audio = tmp.join("sound.aac");
        fs::write(&audio, b"damaged input")?;
        let recovered = assemble(&tmp, None, false, Some(&audio), 60)?;
        assert!(recovered.audio_rejected);
        assert_eq!(verify(&recovered.path)?, 60);
        assert_eq!(fs::read(audio)?, b"damaged input");
        assert!(tmp.join("video-000000.mp4").exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn continuous_hour() -> Result<()> {
        // The regular suite runs at encoder speed. The soak test follows the
        // recorder's real frame deadlines and never opens a physical device.
        let realtime = std::env::var_os("RECORDER_REALTIME_HOUR").is_some();
        let job = synthetic_job();
        let feed = job.display.clone();
        let track = job.mixer.tracks().next().unwrap().clone();
        let start = Instant::now();
        let saved = job.record_paced(
            |_| {},
            || {},
            |n, deadline, _| {
                if realtime {
                    thread::sleep(deadline.saturating_duration_since(Instant::now()));
                }
                if n % FPS == 0 {
                    feed.push((96, 64), [n as u8, 80, 40, 255].repeat(96 * 64));
                    if n >= 4 * FPS {
                        track.receive_at(
                            &[0.4f32; 1600],
                            1,
                            48000,
                            deadline + Duration::from_secs_f64(1. / 30.),
                        );
                    }
                }
                if realtime && n % (300 * FPS) == 0 {
                    println!("Elapsed {:?}, frame {n}", start.elapsed());
                }
                n < 3600 * FPS
            },
        )?;
        if realtime {
            assert!(start.elapsed() >= Duration::from_secs(3600));
        }
        assert!(saved.note.is_none(), "{:?}", saved.note);
        assert_eq!(saved.video_frames, Some(3600 * FPS));
        assert_eq!(verify(&saved.path)?, saved.video_frames.unwrap());
        println!("Hour test: {}", saved.path.display());
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn encoder_crash_and_device_loss() -> Result<()> {
        let mut job = synthetic_job();
        let cam = Feed::default();
        cam.push((32, 32), [255, 0, 0, 255].repeat(32 * 32));
        job.camera = Some(cam.clone());
        let track = job.mixer.tracks().next().unwrap().clone();
        let mut killed = false;
        let saved = job.record_paced(
            |_| {},
            || {},
            |n, _, writer| {
                if n == 10 || n == 30 {
                    track.stream_error(cpal::ErrorKind::Xrun.into());
                }
                if n == 15 {
                    cam.camera_offline(video::camera::Failure::disconnected());
                }
                if n == 45 {
                    cam.camera_frame((32, 32), [255, 0, 0, 255].repeat(32 * 32));
                }
                if n == 200 && !killed {
                    writer.child.lock().unwrap().kill().unwrap();
                    killed = true;
                }
                n < 300
            },
        )?;
        assert!(killed);
        assert!(!saved.partial);
        let note = saved.note.unwrap();
        assert!(
            note.contains("Webcam")
                && note.contains("restarted")
                && note.contains("2 audio buffer"),
            "{note}"
        );
        assert_eq!(verify(&saved.path)?, 300);
        // Decode a pixel under the webcam before, during and after disconnect
        // and again after killing the first encoder. Duration alone misses black frames.
        let pixels = command()
            .arg("-i")
            .arg(&saved.path)
            .args([
                "-vf",
                "select='eq(n,5)+eq(n,25)+eq(n,55)+eq(n,275)',crop=2:2:84:52",
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "-",
            ])
            .output()?;
        assert!(
            pixels.status.success(),
            "{}",
            String::from_utf8_lossy(&pixels.stderr)
        );
        assert_eq!(pixels.stdout.len(), 48);
        for (i, px) in pixels.stdout.chunks_exact(12).enumerate() {
            if i == 1 {
                assert!(px[2] > 140, "screen missing: {px:?}");
            } else {
                assert!(px[0] > 170, "webcam missing: {px:?}");
            }
        }
        assert_eq!(share(&saved.path, 300)?.len(), 1);
        println!("Recovery test: {}", saved.path.display());
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn hardware_fallback_after_segment_boundary() -> Result<()> {
        let mut job = synthetic_job();
        job.size = (320, 240);
        job.encoder = choose_encoder(job.size);
        println!("Fallback from {}", job.encoder);
        let track = job.mixer.tracks().next().unwrap().clone();
        let feed = job.display.clone();
        let mut killed = false;
        let saved = job.record_paced(
            |_| {},
            || {},
            |n, deadline, writer| {
                // One-frame flashes and corresponding audio pulses on both sides of the switch.
                if n == 10 * FPS || n == 68 * FPS {
                    feed.push((96, 64), [255; 4].repeat(96 * 64));
                    track.receive_at(
                        &[0.6f32; 1600],
                        1,
                        48000,
                        deadline + Duration::from_secs_f64(1. / 30.),
                    );
                } else if n == 10 * FPS + 1 || n == 68 * FPS + 1 {
                    feed.push((96, 64), [0, 0, 0, 255].repeat(96 * 64));
                }
                if n == 1950 && !killed {
                    writer.child.lock().unwrap().kill().unwrap();
                    killed = true;
                }
                n < 2100
            },
        )?;
        assert!(killed);
        assert_eq!(verify(&saved.path)?, 2100);
        assert!(saved.note.unwrap().contains("restarted"));
        for second in [10, 68] {
            let audio = command()
                .args(["-ss", &format!("{:.3}", second as f32 - 0.1), "-i"])
                .arg(&saved.path)
                .args(["-t", "0.2", "-vn", "-ac", "1", "-f", "s16le", "-"])
                .output()?;
            let pulse = audio
                .stdout
                .chunks_exact(2)
                .position(|p| i16::from_le_bytes([p[0], p[1]]).unsigned_abs() > 3000)
                .context("Audio pulse missing")?;
            assert!(
                pulse.abs_diff(RATE / 10) <= RATE / FPS,
                "Audio offset exceeded one frame at {second}s: {pulse}"
            );
            let flash = command()
                .args(["-ss", &second.to_string(), "-i"])
                .arg(&saved.path)
                .args([
                    "-frames:v",
                    "1",
                    "-vf",
                    "crop=2:2:160:120",
                    "-pix_fmt",
                    "gray",
                    "-f",
                    "rawvideo",
                    "-",
                ])
                .output()?;
            assert!(
                flash.stdout.first().is_some_and(|p| *p > 220),
                "Flash missing at {second}s"
            );
        }
        println!("Boundary test: {}", saved.path.display());
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn all_encoders_failed_keep_partial_video() -> Result<()> {
        let mut failures = 0;
        let saved = synthetic_job().record_paced(
            |_| {},
            || {},
            |n, _, writer| {
                if (n == 250 && failures == 0) || (n == 480 && failures == 1) {
                    writer.child.lock().unwrap().kill().unwrap();
                    failures += 1;
                }
                n < 500
            },
        )?;
        assert_eq!(failures, 2);
        assert!(saved.partial);
        assert!(saved.note.unwrap().contains("recoverable portion"));
        assert_eq!(verify(&saved.path)?, saved.video_frames.unwrap());
        assert!(saved.video_frames.unwrap() >= 240);
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn encoder_unavailable() -> Result<()> {
        let mut job = synthetic_job();
        job.encoder = "nonexistent_encoder".into();
        let saved = job.record_paced(|_| {}, || {}, |n, _, _| n < 60)?;
        assert!(saved.note.unwrap().contains("restarted"));
        assert_eq!(verify(&saved.path)?, 60);
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn stalled_encoder_is_terminated() -> Result<()> {
        // Generate a long real-time stream without reading stdin.
        let mut cmd = command();
        cmd.args([
            "-re",
            "-f",
            "lavfi",
            "-i",
            "color=size=32x32:rate=1",
            "-t",
            "30",
            "-f",
            "null",
            "-",
        ]);
        let mut pipe = Pipe::open(&mut cmd, Duration::from_millis(300))?;
        let start = Instant::now();
        assert!(pipe.send(&vec![0; 4 * 1024 * 1024]).is_err());
        assert!(start.elapsed() < Duration::from_secs(5));
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn close_source_at_full_resolution() -> Result<()> {
        let feed = Feed::default();
        feed.push((3840, 2160), [7, 91, 123, 255].repeat(3840 * 2160));
        let encoder = choose_encoder((1920, 1080));
        println!("1080p encoder {encoder}");
        let job = Job {
            status: Default::default(),
            display: feed.clone(),
            camera: None,
            overlay: Default::default(),
            mixer: Mixer::default(),
            stop: Default::default(),
            size: (1920, 1080),
            encoder,
            dir: std::env::current_dir()?.join("target/test-recordings"),
        };
        let saved = job.record(
            move |_| {
                thread::spawn(move || {
                    for n in 0..24 {
                        feed.push((3840, 2160), [7, n * 10, 123, 255].repeat(3840 * 2160));
                        thread::sleep(Duration::from_millis(40));
                    }
                    feed.fail("Window closed");
                });
            },
            || {},
        )?;
        assert_eq!(saved.note.as_deref(), Some("Window closed"));
        assert!(saved.partial);
        assert_eq!(verify(&saved.path)?, saved.video_frames.unwrap());
        assert_eq!(share(&saved.path, saved.video_frames.unwrap())?.len(), 1);
        Ok(())
    }
    #[test]
    #[ignore = "requires FFmpeg"]
    fn long_share() -> Result<()> {
        let dir = std::env::current_dir()?.join("target/test-recordings");
        let (path, tmp) = reserve(&dir, "mp4")?;
        run(command()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=640x360:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=700:sample_rate=48000",
                "-t",
                "510",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-c:a",
                "aac",
            ])
            .arg(&path))?;
        let _ = fs::remove_dir(tmp);
        let clips = share(&path, 510 * 30)?;
        assert_eq!(clips.len(), 2);
        for p in clips {
            let bytes = fs::metadata(&p)?.len();
            println!("{} bytes in {}", bytes, p.display());
            assert!(bytes < CAP)
        }
        Ok(())
    }
    #[test]
    #[ignore = "requires FFmpeg"]
    fn encode_and_split() -> Result<()> {
        let dir = std::env::current_dir()?
            .join("target")
            .join("test-recordings");
        let feed = Feed::default();
        feed.push((320, 240), [17, 65, 250, 255].repeat(320 * 240));
        let cam = Feed::default();
        cam.push((120, 80), [255, 12, 0, 255].repeat(120 * 80));
        let stop = Arc::new(AtomicBool::new(false));
        let job = Job {
            status: Default::default(),
            display: feed.clone(),
            camera: Some(cam),
            overlay: Default::default(),
            mixer: Mixer::tone(),
            stop: stop.clone(),
            size: (320, 240),
            encoder: "libx264".into(),
            dir,
        };
        let saved = job.record(
            move |_| {
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(1110));
                    feed.push((100, 400), [1, 182, 99, 255].repeat(100 * 400));
                    thread::sleep(Duration::from_millis(1410));
                    stop.store(true, Ordering::Release);
                });
            },
            || {},
        )?;
        let frames = saved.video_frames.unwrap();
        assert_eq!(verify(&saved.path)?, frames);
        let single = share(&saved.path, frames)?;
        assert_eq!(single.len(), 1);
        let (unused, tmp) = reserve(saved.path.parent().unwrap(), "mp4")?;
        let clips = split(&tmp, &single[0], 2)?;
        assert_eq!(verify(&clips[0])? + verify(&clips[1])?, frames);
        assert!(!unused.exists());
        assert_eq!(clips.len(), 2);
        assert!(clips.iter().all(|p| fs::metadata(p).unwrap().len() < CAP));
        Ok(())
    }
}
