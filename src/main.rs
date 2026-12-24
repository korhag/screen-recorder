#![cfg_attr(windows, windows_subsystem = "windows")]
mod audio;
mod encode;
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "mac.rs")]
mod platform;
mod video;
#[derive(Clone, Debug)]
struct Source {
    name: String,
    #[cfg(windows)]
    pid: u32,
    id: usize,
    window: bool,
}
mod controls;
mod ui;
mod updates;
use audio::{Input, Level, Mixer};
use eframe::egui::{self, ViewportCommand as VC};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
use video::{Feed, Overlay};

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Preferences {
    levels: [Level; 2],
    #[serde(default)]
    audio_format: encode::AudioFormat,
    cursor: bool,
    share: bool,
    overlay: Overlay,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            levels: [
                Level {
                    enabled: true,
                    percent: 100,
                },
                Level {
                    enabled: false,
                    percent: 100,
                },
            ],
            audio_format: Default::default(),
            cursor: true,
            share: true,
            overlay: Default::default(),
        }
    }
}
fn config() -> PathBuf {
    if cfg!(test) {
        return PathBuf::from("target/test-recordings/settings.json");
    }
    directories::ProjectDirs::from("", "", "Screen Recorder")
        .unwrap()
        .config_dir()
        .join("settings.json")
}
fn diagnostic(detail: &str) {
    use std::io::Write;
    let path = config().with_file_name("recorder.log");
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let rotate = fs::metadata(&path).is_ok_and(|m| m.len() > 1_000_000);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(rotate)
        .append(!rotate)
        .open(path)
    {
        let _ = writeln!(f, "{} {detail}", chrono::Local::now().to_rfc3339());
    }
}
impl Preferences {
    fn save(self) {
        let path = config();
        let _ = fs::create_dir_all(path.parent().unwrap());
        if let Ok(data) = serde_json::to_vec(&self) {
            let _ = fs::write(path, data);
        }
    }
}

#[test]
fn older_settings_keep_audio_levels_and_video_preferences() {
    let mut prior = serde_json::to_value(Preferences::default()).unwrap();
    prior.as_object_mut().unwrap().remove("audio_format");
    prior["levels"][1]["percent"] = 175.into();
    prior["share"] = false.into();
    let prefs: Preferences = serde_json::from_value(prior).unwrap();
    assert_eq!(prefs.audio_format, encode::AudioFormat::M4a);
    assert_eq!(prefs.levels[1].percent, 175);
    assert!(!prefs.share);
}

enum Event {
    Active,
    Stop,
    Started(Instant),
    Finishing,
    Saved(encode::Saved),
    Shared(Vec<PathBuf>),
    Error(String),
    Prepared(u64, String),
}
#[derive(Clone)]
struct Notify(mpsc::Sender<Event>, egui::Context);
impl Notify {
    fn send(&self, e: Event) {
        let _ = self.0.send(e);
        self.1.request_repaint()
    }
}
#[derive(Clone, Copy, PartialEq)]
enum State {
    Setup,
    Countdown(Instant),
    Starting,
    Recording(Instant),
    Finishing,
    Sharing,
    Done,
}
enum Target {
    None,
    Audio,
    Video(Source, Feed),
}
struct App {
    updates: Option<updates::Updates>,
    prefs: Preferences,
    state: State,
    controls: controls::Controls,
    tx: Notify,
    rx: mpsc::Receiver<Event>,
    stop: Arc<AtomicBool>,
    target: Target,
    camera: Option<Feed>,
    camera_details: bool,
    inputs: [Option<Input>; 2],
    status: Arc<std::sync::Mutex<String>>,
    saved: Option<encode::Saved>,
    clips: Vec<PathBuf>,
    error: Option<String>,
    textures: [ui::Texture; 2],
    picker: Option<Vec<Source>>,
    filter: String,
    encoder: Option<String>,
    generation: u64,
    size: video::Size,
    seconds: u64,
}
impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let prefs = fs::read(config())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self::with_controls(cc.egui_ctx.clone(), prefs, controls::Controls::new)
    }
    fn with_controls(
        ctx: egui::Context,
        prefs: Preferences,
        controls: impl FnOnce(Notify) -> controls::Controls,
    ) -> Self {
        ui::style(&ctx);
        let (sender, rx) = mpsc::channel();
        let tx = Notify(sender, ctx);
        Self {
            updates: updates::Updates::installed(),
            prefs,
            state: State::Setup,
            controls: controls(tx.clone()),
            tx,
            rx,
            stop: Default::default(),
            target: Target::None,
            camera: None,
            camera_details: false,
            inputs: [None, None],
            status: Default::default(),
            saved: None,
            clips: vec![],
            error: None,
            textures: Default::default(),
            picker: None,
            filter: String::new(),
            encoder: None,
            generation: 0,
            size: (0, 0),
            seconds: 0,
        }
    }
    fn select(&mut self, s: Source) {
        let feed = platform::start(s.clone(), self.prefs.cursor);
        self.set_target(Target::Video(s, feed));
    }
    fn set_target(&mut self, target: Target) {
        if let Target::Video(_, old) = &self.target {
            old.stop()
        }
        self.textures[0] = Default::default();
        if !matches!(target, Target::Video(..)) {
            if let Some(cam) = self.camera.take() {
                cam.stop()
            }
            self.camera_details = false;
            self.textures[1] = Default::default();
        }
        self.error = None;
        self.target = target;
        self.picker = None;
        for i in 0..2 {
            self.audio(i)
        }
    }
    fn audio(&mut self, i: usize) {
        if !self.prefs.levels[i].enabled || matches!(self.target, Target::None) {
            self.inputs[i] = None;
        } else if self.inputs[i].is_none() {
            self.inputs[i] = Some(audio::listen(i == 0));
        }
    }
    fn release(&mut self) {
        self.set_target(Target::None);
        self.controls.status(None);
    }
    fn issue(&self) -> Option<String> {
        match &self.target {
            Target::Video(_, display) => display.error(),
            Target::Audio => {
                if !self.prefs.levels.iter().any(|level| level.gain() > 0.) {
                    return Some(
                        "Enable Computer or Microphone and set its volume above 0%.".into(),
                    );
                }
                // A quiet device is ready even if its meter has never moved.
                let ready = self
                    .inputs
                    .iter()
                    .zip(self.prefs.levels)
                    .any(|(input, level)| {
                        level.gain() > 0.
                            && input.as_ref().is_some_and(|a| a.track.error().is_none())
                    });
                (!ready).then(|| "Waiting for an available audio source.".into())
            }
            Target::None => None,
        }
    }
    fn warning(&self) -> String {
        let mut warnings = Vec::new();
        for (input, name) in self.inputs.iter().zip(["computer audio", "microphone"]) {
            if input.as_ref().is_some_and(|a| a.track.error().is_some()) {
                warnings.push(format!("Reconnecting {name}…"));
            }
        }
        if matches!(self.state, State::Recording(_)) {
            let status = self.status.lock().unwrap().clone();
            if !status.is_empty() {
                warnings.push(status);
            }
        }
        warnings.join(" ")
    }
    fn countdown(&mut self) {
        self.prefs.save();
        self.error = None;
        self.encoder = None;
        self.generation += 1;
        if let Target::Video(_, display) = &self.target {
            let Some(frame) = display.latest() else {
                return;
            };
            self.size = video::canvas(frame.size);
            let (tx, size, generation) = (self.tx.clone(), self.size, self.generation);
            thread::spawn(move || {
                tx.send(Event::Prepared(generation, encode::choose_encoder(size)))
            });
        }
        self.state = State::Countdown(Instant::now());
    }
    fn begin(&mut self, ctx: &egui::Context) {
        self.textures = Default::default();
        if self.issue().is_some() {
            // Setup displays the live issue and clears it if the device recovers.
            self.state = State::Setup;
            return;
        }
        self.state = State::Starting;
        self.stop = Default::default();
        let source = |i: usize| {
            self.inputs[i]
                .as_ref()
                .map(|input| (input.track.clone(), self.prefs.levels[i].gain()))
        };
        let mixer = Mixer::new(source(0), source(1));
        self.status = Default::default();
        let stop = self.stop.clone();
        let dir = encode::folder();
        enum Recording {
            Audio(encode::AudioJob),
            Video(encode::Job),
        }
        let job = match &self.target {
            Target::Audio => Recording::Audio(encode::AudioJob {
                mixer,
                stop,
                dir,
                format: self.prefs.audio_format,
            }),
            Target::Video(_, display) => {
                display.live.store(true, Ordering::Relaxed);
                if let Some(c) = &self.camera {
                    c.live.store(true, Ordering::Relaxed)
                }
                Recording::Video(encode::Job {
                    status: self.status.clone(),
                    display: display.clone(),
                    camera: self.camera.clone(),
                    overlay: self.prefs.overlay,
                    mixer,
                    stop,
                    dir,
                    size: self.size,
                    encoder: self.encoder.take().unwrap(),
                })
            }
            Target::None => unreachable!("recording needs a target"),
        };
        let tx = self.tx.clone();
        ctx.send_viewport_cmd(VC::Minimized(true));
        thread::spawn(move || {
            let started = |t| tx.send(Event::Started(t));
            let finishing = || tx.send(Event::Finishing);
            let result = match job {
                Recording::Audio(job) => job.record(started, finishing),
                Recording::Video(job) => {
                    thread::sleep(Duration::from_millis(300));
                    job.record(started, finishing)
                }
            };
            match result {
                Ok(saved) => tx.send(Event::Saved(saved)),
                Err(e) => {
                    diagnostic(&format!("Recording: {e:#}"));
                    tx.send(Event::Error(format!("Recording stopped. {e}")))
                }
            }
        });
    }
    fn halt(&mut self) {
        if matches!(self.state, State::Countdown(_)) {
            self.state = State::Setup;
            return;
        }
        self.stop.store(true, Ordering::Release);
    }
    fn restore(&mut self, ctx: &egui::Context) {
        self.release();
        ctx.send_viewport_cmd(VC::Title("Screen Recorder".into()));
        ctx.send_viewport_cmd(VC::Minimized(false));
        ctx.send_viewport_cmd(VC::Focus);
    }
    fn events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Active if self.state == State::Setup => {
                    if let Some(s) = platform::active() {
                        self.select(s);
                        ctx.send_viewport_cmd(VC::Minimized(false));
                        ctx.send_viewport_cmd(VC::Focus)
                    }
                }
                Event::Active => {}
                Event::Stop => self.halt(),
                Event::Prepared(g, e) => {
                    if g == self.generation {
                        self.encoder = Some(e)
                    }
                }
                Event::Started(t) => {
                    self.state = State::Recording(t);
                    self.seconds = u64::MAX;
                }
                Event::Finishing => {
                    self.restore(ctx);
                    self.state = State::Finishing;
                }
                Event::Saved(saved) => {
                    if saved.partial || saved.note.is_some() {
                        if let Some(updates) = &mut self.updates {
                            updates.pause_restart();
                        }
                    }
                    if let Some(frames) = saved.video_frames.filter(|_| self.prefs.share) {
                        self.state = State::Sharing;
                        let tx = self.tx.clone();
                        let path = saved.path.clone();
                        thread::spawn(move || match encode::share(&path, frames) {
                            Ok(paths) => tx.send(Event::Shared(paths)),
                            Err(e) => tx.send(Event::Error(format!(
                                "Original saved. Share export failed. {e:#}"
                            ))),
                        });
                    } else {
                        self.state = State::Done
                    }
                    self.saved = Some(saved);
                }
                Event::Shared(paths) => {
                    self.clips = paths;
                    self.state = State::Done
                }
                Event::Error(e) => {
                    if let Some(updates) = &mut self.updates {
                        updates.pause_restart();
                    }
                    self.restore(ctx);
                    self.error = Some(e);
                    self.state = State::Done
                }
            }
        }
        if let State::Recording(since) = self.state {
            let seconds = since.elapsed().as_secs();
            if self.seconds != seconds {
                self.seconds = seconds;
                let mut title =
                    format!("Recording  {}   •   Screen Recorder", ui::duration(seconds));
                let warning = self.warning();
                if !warning.is_empty() {
                    title.push_str("  ");
                    title.push_str(&warning);
                }
                if let Some(video::camera::Status::Issue(error)) =
                    self.camera.as_ref().map(Feed::camera_status)
                {
                    title.push_str("  ");
                    title.push_str(error.cause.message());
                }
                ctx.send_viewport_cmd(VC::Title(title.clone()));
                self.controls.status(Some(&title));
            }
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.events(ctx);
        if ctx.input(|i| i.viewport().close_requested())
            && !matches!(self.state, State::Setup | State::Done | State::Countdown(_))
        {
            ctx.send_viewport_cmd(VC::CancelClose);
            self.halt();
        }
        if let State::Countdown(at) = self.state {
            if at.elapsed() >= Duration::from_secs(3)
                && (matches!(self.target, Target::Audio) || self.encoder.is_some())
            {
                self.begin(ctx)
            }
        }
        self.draw(ctx);
        if let Some(updates) = &mut self.updates {
            updates.poll(ctx, self.state);
        }
        let delay = match self.state {
            State::Setup if !matches!(self.target, Target::None) || self.camera.is_some() => 70,
            State::Countdown(_) => 60,
            State::Starting | State::Recording(_) => 200,
            _ => 500,
        };
        ctx.request_repaint_after(Duration::from_millis(delay));
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.halt();
        self.release();
        self.prefs.save()
    }
}
fn main() -> eframe::Result {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--verify-install")) {
        if !encode::binary().is_file() {
            std::process::exit(1);
        }
        return Ok(());
    }
    // Match the installed launcher shortcuts before Windows sees our first window.
    // Portable copies must not be grouped with an unrelated installed workspace.
    #[cfg(windows)]
    if std::env::var_os("SCREEN_RECORDER_SESSION").is_some() {
        unsafe {
            windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(
                windows_sys::core::w!("Korhag.ScreenRecorder.Desktop"),
            );
        }
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(controls::icon())
            .with_inner_size([496., 680.])
            .with_min_inner_size([440., 560.]),
        ..Default::default()
    };
    eframe::run_native(
        "Screen Recorder",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
