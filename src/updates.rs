use crate::State;
use eframe::egui::{self, Button, Context, Ui, ViewportCommand};
use serde::Deserialize;
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default, Deserialize)]
struct Status {
    running: String,
    message: String,
    available: bool,
    busy: bool,
    ready: bool,
    error: String,
}

pub struct Updates {
    session: PathBuf,
    status: Status,
    open: bool,
    next: Instant,
    started: bool,
    request_error: String,
}

fn idle(state: State) -> bool {
    matches!(state, State::Setup | State::Done)
}

impl Updates {
    pub fn installed() -> Option<Self> {
        let session = PathBuf::from(std::env::var_os("SCREEN_RECORDER_SESSION")?);
        let status = serde_json::from_slice(&fs::read(session.join("status.json")).ok()?).ok()?;
        Some(Self {
            session,
            status,
            open: false,
            next: Instant::now(),
            started: false,
            request_error: String::new(),
        })
    }

    pub fn indicator(&mut self, ui: &mut Ui) {
        let label = if self.status.busy {
            "Updating…".into()
        } else if !self.status.error.is_empty() {
            "Update !".into()
        } else if self.status.available {
            "Update".into()
        } else {
            format!("v{VERSION}")
        };
        if ui
            .link(label)
            .on_hover_text("Screen Recorder updates")
            .clicked()
        {
            self.open = true;
        }
    }

    fn signal(&mut self, name: &str) -> bool {
        match fs::write(self.session.join(name), []) {
            Ok(()) => {
                self.request_error.clear();
                true
            }
            Err(e) => {
                self.request_error = format!("Cannot contact launcher. {e}");
                false
            }
        }
    }

    pub fn poll(&mut self, ctx: &Context, state: State) {
        if !self.started {
            self.started = self.signal("started");
        }
        if Instant::now() >= self.next {
            self.next = Instant::now() + Duration::from_millis(500);
            if let Ok(data) = fs::read(self.session.join("status.json")) {
                if let Ok(status) = serde_json::from_slice(&data) {
                    self.status = status;
                }
            }
        }
        // A recording may have started while Cargo was building.
        if self.status.ready && idle(state) && self.signal("restart") {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if !self.open {
            return;
        }
        let mut open = true;
        egui::Window::new("Screen Recorder updates")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(335.)
            .show(ctx, |ui| {
                ui.strong(format!(
                    "Version {VERSION}  ·  Build {}",
                    self.status.running
                ));
                ui.label(&self.status.message);
                if self.status.busy {
                    ui.spinner();
                }
                if !idle(state) {
                    ui.label("Restart is paused until recording and export finish.");
                }
                for error in [&self.status.error, &self.request_error] {
                    if !error.is_empty() {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                }
                ui.horizontal(|ui| {
                    let enabled = !self.status.busy && !self.status.ready;
                    if ui
                        .add_enabled(enabled, Button::new("Check for updates"))
                        .clicked()
                    {
                        self.signal("check");
                    }
                    if ui
                        .add_enabled(
                            enabled && idle(state) && self.status.available,
                            Button::new("Update & Restart"),
                        )
                        .clicked()
                    {
                        self.signal("update");
                    }
                });
            });
        self.open = open;
    }
}

#[test]
fn installed_header_displays_manifest_version() {
    let ctx = Context::default();
    let mut updates = Updates {
        session: PathBuf::new(),
        status: Status::default(),
        open: false,
        next: Instant::now(),
        started: true,
        request_error: String::new(),
    };
    let output = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| updates.indicator(ui));
    });
    let label = format!("v{VERSION}");
    assert!(output.shapes.iter().any(|s| matches!(
        &s.shape, egui::Shape::Text(t) if t.galley.text() == label
    )));
}

#[test]
fn restart_only_when_idle() {
    assert!(idle(State::Setup) && idle(State::Done));
    for state in [
        State::Countdown(Instant::now()),
        State::Starting,
        State::Recording(Instant::now()),
        State::Finishing,
        State::Sharing,
    ] {
        assert!(!idle(state));
    }
}
