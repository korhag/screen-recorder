use crate::{
    audio::{Mixer, RATE},
    video::{self, Feed, Overlay, Size},
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub const CAP: u64 = 60_000_000;
const FPS: usize = 30;
pub fn folder() -> PathBuf {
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
struct Pipe(Option<Child>);
impl Pipe {
    fn new(c: &mut Command) -> Result<Self> {
        Ok(Self(Some(
            c.stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .context("Cannot start encoder")?,
        )))
    }
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        if let Err(e) = self
            .0
            .as_mut()
            .unwrap()
            .stdin
            .as_mut()
            .unwrap()
            .write_all(bytes)
        {
            self.close()?;
            return Err(e.into());
        }
        Ok(())
    }
    fn close(&mut self) -> Result<()> {
        let Some(c) = self.0.take() else {
            return Ok(());
        };
        let result = c.wait_with_output()?;
        ensure!(
            result.status.success(),
            "Encoding stopped. {}",
            String::from_utf8_lossy(&result.stderr).trim()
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
        if run(test.args(["-f", "null", "-"])).is_ok() {
            return enc.to_string();
        }
    }
    "libx264".into()
}
pub struct Job {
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
    pub frames: usize,
    pub note: Option<String>,
}

fn reserve(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    fs::create_dir_all(dir)?;
    let base = chrono::Local::now().format("%Y-%m-%d %H-%M-%S");
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{base}")
        } else {
            format!("{base} ({i})")
        };
        let original = dir.join(format!("{name}.mp4"));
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

impl Job {
    pub fn record(
        mut self,
        started: impl FnOnce(Instant),
        finishing: impl FnOnce(),
    ) -> Result<Saved> {
        let (path, tmp) = reserve(&self.dir)?;
        let video = tmp.join("video.mp4");
        let audio = tmp.join("sound.aac");
        let output = tmp.join("completed.mp4");
        let mut cmd = command();
        input(&mut cmd, &self.encoder);
        cmd.args([
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgba",
            "-video_size",
            &format!("{}x{}", self.size.0, self.size.1),
            "-framerate",
            "30",
            "-i",
            "pipe:0",
        ]);
        codec(&mut cmd, &self.encoder);
        let mut writer = Pipe::new(
            cmd.args([
                "-movflags",
                "+frag_keyframe+empty_moov+default_base_moof",
                "-bf",
                "0",
            ])
            .arg(&video),
        )?;
        let mut sound = if self.mixer.tracks.is_empty() {
            None
        } else {
            Some(Pipe::new(
                command()
                    .args([
                        "-f", "s16le", "-ar", "48000", "-ac", "2", "-i", "pipe:0", "-c:a", "aac",
                        "-b:a", "160k", "-f", "adts",
                    ])
                    .arg(&audio),
            )?)
        };
        let start = Instant::now();
        started(start);
        let mut frames = 0;
        let mut last = None;
        let mut last_cam = None;
        let mut pixels = Vec::new();
        let mut note = None;
        let mut until = None;
        // Delay by three frames to give both audio capture callbacks time to deliver samples.
        loop {
            if until.is_none() {
                note = self
                    .display
                    .error()
                    .or_else(|| self.camera.as_ref().and_then(Feed::error))
                    .or_else(|| self.mixer.tracks.iter().find_map(|(t, _)| t.error()));
                if self.stop.load(Ordering::Acquire) || note.is_some() {
                    until =
                        Some(((start.elapsed().as_secs_f64() * FPS as f64).ceil() as usize).max(1));
                }
            }
            if until.is_some_and(|n| frames >= n) {
                break;
            }
            let deadline = start + Duration::from_secs_f64(frames as f64 / FPS as f64);
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            if deadline.elapsed() > Duration::from_secs(2) {
                note = Some("Encoder fell behind. Recording stopped to preserve sync.".into());
                break;
            }
            let frame = self
                .display
                .latest()
                .context("No screen frames available")?;
            let cam = self.camera.as_ref().and_then(Feed::latest);
            if last.as_ref().is_none_or(|prev| !Arc::ptr_eq(prev, &frame))
                || cam
                    .as_ref()
                    .is_some_and(|c| last_cam.as_ref().is_none_or(|p| !Arc::ptr_eq(p, c)))
            {
                pixels = video::compose(&frame, cam.as_deref(), self.overlay, self.size)?;
                last = Some(frame);
                last_cam = cam;
            }
            writer.send(&pixels)?;
            if let Some(s) = &mut sound {
                if frames >= 3 {
                    s.send(
                        &self
                            .mixer
                            .pcm(start, (frames - 3) * (RATE / FPS), RATE / FPS),
                    )?
                }
            }
            frames += 1;
        }
        finishing();
        if let Some(s) = &mut sound {
            for i in frames.saturating_sub(3)..frames {
                s.send(&self.mixer.pcm(start, i * (RATE / FPS), RATE / FPS))?
            }
            s.close()?;
        }
        writer.close()?;
        let mut mux = command();
        mux.arg("-i").arg(&video);
        if sound.is_some() {
            mux.arg("-i").arg(&audio).args(["-bsf:a", "aac_adtstoasc"]);
        }
        run(mux
            .args(["-c", "copy", "-movflags", "+faststart"])
            .arg(&output))?;
        ensure!(
            fs::metadata(&output)?.len() > 0 && !path.exists(),
            "Could not publish video"
        );
        fs::rename(output, &path)?;
        let _ = fs::remove_file(video);
        if sound.is_some() {
            let _ = fs::remove_file(audio);
        }
        let _ = fs::remove_dir(tmp);
        Ok(Saved { path, frames, note })
    }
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
    info.lines()
        .rev()
        .find_map(|line| line.strip_prefix("frame=")?.trim().parse().ok())
        .context("Cannot verify playback")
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
    #[test]
    #[ignore = "requires FFmpeg"]
    fn close_source_at_full_resolution() -> Result<()> {
        let feed = Feed::default();
        feed.push((3840, 2160), [7, 91, 123, 255].repeat(3840 * 2160));
        let encoder = choose_encoder((1920, 1080));
        println!("1080p encoder {encoder}");
        let job = Job {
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
        assert_eq!(verify(&saved.path)?, saved.frames);
        assert_eq!(share(&saved.path, saved.frames)?.len(), 1);
        Ok(())
    }
    #[test]
    #[ignore = "requires FFmpeg"]
    fn long_share() -> Result<()> {
        let dir = std::env::current_dir()?.join("target/test-recordings");
        let (path, tmp) = reserve(&dir)?;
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
        assert_eq!(verify(&saved.path)?, saved.frames);
        let single = share(&saved.path, saved.frames)?;
        assert_eq!(single.len(), 1);
        let (unused, tmp) = reserve(saved.path.parent().unwrap())?;
        let clips = split(&tmp, &single[0], 2)?;
        assert_eq!(verify(&clips[0])? + verify(&clips[1])?, saved.frames);
        assert!(!unused.exists());
        assert_eq!(clips.len(), 2);
        assert!(clips.iter().all(|p| fs::metadata(p).unwrap().len() < CAP));
        Ok(())
    }
}
