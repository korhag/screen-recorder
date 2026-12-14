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
            cursor: true,
            share: true,
            overlay: Default::default(),
        }
    }
}
fn config() -> PathBuf {
    directories::ProjectDirs::from("", "", "Screen Recorder")
        .unwrap()
        .config_dir()
        .join("settings.json")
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
struct App {
    prefs: Preferences,
    state: State,
    controls: controls::Controls,
    tx: Notify,
    rx: mpsc::Receiver<Event>,
    stop: Arc<AtomicBool>,
    source: Option<Source>,
    display: Option<Feed>,
    camera: Option<Feed>,
    inputs: [Option<Input>; 2],
    input_errors: [Option<String>; 2],
    original: Option<PathBuf>,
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
        let ctx = cc.egui_ctx.clone();
        ui::style(&ctx);
        let (sender, rx) = mpsc::channel();
        let tx = Notify(sender, ctx);
        let prefs = fs::read(config())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self {
            prefs,
            state: State::Setup,
            controls: controls::Controls::new(tx.clone()),
            tx,
            rx,
            stop: Default::default(),
            source: None,
            display: None,
            camera: None,
            inputs: [None, None],
            input_errors: [None, None],
            original: None,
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
        if let Some(old) = self.display.take() {
            old.stop()
        }
        self.textures[0] = Default::default();
        self.error = None;
        self.display = Some(platform::start(s.clone(), self.prefs.cursor));
        self.source = Some(s);
        self.picker = None;
        for i in 0..2 {
            if self.inputs[i].is_none() {
                self.audio(i)
            }
        }
    }
    fn audio(&mut self, i: usize) {
        self.input_errors[i] = None;
        self.inputs[i] = None;
        if self.prefs.levels[i].enabled && self.source.is_some() {
            match audio::listen(i == 0) {
                Ok(a) => self.inputs[i] = Some(a),
                Err(e) => {
                    self.input_errors[i] = Some(format!(
                        "{} unavailable. Disable it or retry. {e}",
                        if i == 0 {
                            "Computer audio"
                        } else {
                            "Microphone"
                        }
                    ))
                }
            }
        }
    }
    fn release(&mut self) {
        if let Some(feed) = self.display.take() {
            feed.stop()
        }
        if let Some(cam) = self.camera.take() {
            cam.stop()
        }
        self.inputs = [None, None];
        self.source = None;
        self.input_errors = [None, None];
        self.textures = Default::default();
        self.controls.status(None);
    }
    fn issue(&self) -> Option<String> {
        self.display
            .as_ref()
            .and_then(Feed::error)
            .or_else(|| {
                self.camera
                    .as_ref()
                    .and_then(Feed::error)
                    .map(|s| format!("Webcam unavailable. Turn it off or retry. {s}"))
            })
            .or_else(|| self.input_errors.iter().flatten().next().cloned())
            .or_else(|| self.inputs.iter().flatten().find_map(|a| a.track.error()))
    }
    fn countdown(&mut self) {
        self.prefs.save();
        self.error = None;
        self.size = video::canvas(self.display.as_ref().unwrap().latest().unwrap().size);
        self.state = State::Countdown(Instant::now());
        self.encoder = None;
        self.generation += 1;
        let (tx, size, generation) = (self.tx.clone(), self.size, self.generation);
        thread::spawn(move || tx.send(Event::Prepared(generation, encode::choose_encoder(size))));
    }
    fn begin(&mut self, ctx: &egui::Context) {
        self.textures = Default::default();
        if let Some(msg) = self.issue() {
            self.error = Some(msg);
            self.state = State::Setup;
            return;
        }
        self.state = State::Starting;
        self.stop = Default::default();
        let mut mixer = Mixer::default();
        for (input, l) in self.inputs.iter().zip(self.prefs.levels) {
            if let Some(a) = input {
                mixer.tracks.push((a.track.clone(), l.gain()))
            }
        }
        let display = self.display.as_ref().unwrap().clone();
        display.live.store(true, Ordering::Relaxed);
        if let Some(c) = &self.camera {
            c.live.store(true, Ordering::Relaxed)
        }
        let job = encode::Job {
            display,
            camera: self.camera.clone(),
            overlay: self.prefs.overlay,
            mixer,
            stop: self.stop.clone(),
            size: self.size,
            encoder: self.encoder.take().unwrap(),
            dir: encode::folder(),
        };
        let tx = self.tx.clone();
        ctx.send_viewport_cmd(VC::Minimized(true));
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            let result = job.record(|t| tx.send(Event::Started(t)), || tx.send(Event::Finishing));
            match result {
                Ok(saved) => tx.send(Event::Saved(saved)),
                Err(e) => tx.send(Event::Error(format!("Recording failed. {e:#}"))),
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
                    self.original = Some(saved.path.clone());
                    self.error = saved.note;
                    if self.prefs.share {
                        self.state = State::Sharing;
                        let tx = self.tx.clone();
                        thread::spawn(move || match encode::share(&saved.path, saved.frames) {
                            Ok(paths) => tx.send(Event::Shared(paths)),
                            Err(e) => tx.send(Event::Error(format!(
                                "Original saved. Share export failed. {e:#}"
                            ))),
                        });
                    } else {
                        self.state = State::Done
                    }
                }
                Event::Shared(paths) => {
                    self.clips = paths;
                    self.state = State::Done
                }
                Event::Error(e) => {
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
                let title = format!("Recording  {}   •   Screen Recorder", ui::duration(seconds));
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
            if at.elapsed() >= Duration::from_secs(3) && self.encoder.is_some() {
                self.begin(ctx)
            }
        }
        self.draw(ctx);
        let delay = match self.state {
            State::Setup if self.display.is_some() || self.camera.is_some() => 70,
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
