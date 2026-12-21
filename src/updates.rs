use crate::{ui::muted, State};
use eframe::egui::{self, Button, Context, RichText, Ui, ViewportCommand};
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
    restart_paused: bool,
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
            restart_paused: false,
            request_error: String::new(),
        })
    }

    pub fn indicator(&mut self, ui: &mut Ui, state: State) {
        let version = muted(format!("v{VERSION}"));
        if !idle(state) {
            ui.label(version);
            return;
        }
        if ui
            .link(version)
            .on_hover_text("Build details and manual update check")
            .clicked()
        {
            self.open = true;
        }
        if self.status.busy {
            ui.label(muted("Updating…"))
                .on_hover_text(&self.status.message);
        } else if self.status.ready {
            // A recording warning can hold an otherwise automatic restart.
            if ui.button("Restart now").clicked() {
                self.restart(ui.ctx());
            }
        } else if self.status.available {
            let label = if self.status.error.is_empty() && self.request_error.is_empty() {
                "↓  Update & restart"
            } else {
                "Retry update"
            };
            let tag = Button::new(
                RichText::new(label)
                    .size(13.)
                    .color(ui.visuals().selection.bg_fill),
            )
            .corner_radius(14);
            if ui
                .add(tag)
                .on_hover_text("Build the local changes and restart when idle")
                .clicked()
            {
                self.request("update");
            }
        }
    }

    fn request(&mut self, name: &str) {
        if self.signal(name) {
            self.restart_paused = false;
            self.status.busy = true;
            self.status.available = false;
            self.status.error.clear();
            self.status.message = "Checking project folder…".into();
        }
    }

    // A failed save or export also enters Done. Keep the result visible and let
    // the user explicitly resume the restart, even if they leave that screen.
    pub fn pause_restart(&mut self) {
        self.restart_paused = true;
    }

    fn restart(&mut self, ctx: &Context) {
        if self.signal("restart") {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn refresh(&mut self) {
        // Keep the action disabled until the launcher acknowledges the request.
        if self.status.busy
            && (self.session.join("update").exists() || self.session.join("check").exists())
        {
            return;
        }
        if let Ok(data) = fs::read(self.session.join("status.json")) {
            if let Ok(status) = serde_json::from_slice(&data) {
                self.status = status;
            }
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
            self.refresh();
        }
        // A recording may have started while Cargo was building.
        if !idle(state) {
            self.open = false;
            return;
        }
        if self.status.ready && !self.restart_paused {
            self.restart(ctx);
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
                        self.request("check");
                    }
                    if ui
                        .add_enabled(
                            enabled && self.status.available,
                            Button::new("Update & restart"),
                        )
                        .clicked()
                    {
                        self.request("update");
                    }
                });
            });
        self.open = open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, FullOutput, Pos2, RawInput, Shape};

    fn recorder() -> Updates {
        Updates {
            session: PathBuf::new(),
            status: Status::default(),
            open: false,
            next: Instant::now(),
            started: true,
            restart_paused: false,
            request_error: String::new(),
        }
    }

    fn draw(ctx: &Context, updates: &mut Updates, state: State, events: Vec<Event>) -> FullOutput {
        crate::ui::style(ctx);
        ctx.run(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(440., 560.),
                )),
                events,
                ..Default::default()
            },
            |ctx| crate::ui::footer(ctx, Some(updates), state),
        )
    }

    fn label(output: &FullOutput, text: &str) -> Option<Pos2> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Text(t) if t.galley.text().contains(text) => Some(t.pos + t.galley.size() / 2.),
            _ => None,
        })
    }

    #[test]
    fn footer_stays_quiet_when_current_or_recording() {
        let ctx = Context::default();
        let mut updates = recorder();
        let version = format!("v{VERSION}");
        let output = draw(&ctx, &mut updates, State::Setup, vec![]);
        let position = label(&output, &version).unwrap();
        assert!((516. ..560.).contains(&position.y));
        assert!(label(&output, "Update").is_none());
        updates.status.available = true;
        for state in [
            State::Countdown(Instant::now()),
            State::Starting,
            State::Recording(Instant::now()),
            State::Finishing,
            State::Sharing,
        ] {
            let output = draw(&ctx, &mut updates, state, vec![]);
            assert_eq!(label(&output, &version), Some(position));
            assert!(label(&output, "Update").is_none());
        }
    }

    #[test]
    fn one_click_builds_and_restart_waits_for_safe_results() {
        let ctx = Context::default();
        let mut updates = recorder();
        let session = std::env::temp_dir().join(format!("recorder-update-{}", std::process::id()));
        fs::create_dir(&session).unwrap();
        updates.session = session.clone();
        updates.status.available = true;
        let output = draw(&ctx, &mut updates, State::Setup, vec![]);
        let pos = label(&output, "Update & restart").unwrap();
        let version = label(&output, &format!("v{VERSION}")).unwrap();
        assert!(pos.x > version.x && pos.x < 440. && (pos.y - version.y).abs() < 2.);
        for pressed in [true, false] {
            draw(
                &ctx,
                &mut updates,
                State::Setup,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(session.join("update").exists());
        assert!(updates.status.busy && !updates.open);
        let output = draw(&ctx, &mut updates, State::Setup, vec![]);
        assert!(label(&output, "Updating…").is_some());
        assert!(label(&output, "Update & restart").is_none());

        fs::remove_file(session.join("update")).unwrap();
        updates.status = Status {
            ready: true,
            ..Default::default()
        };
        for state in [
            State::Countdown(Instant::now()),
            State::Starting,
            State::Recording(Instant::now()),
            State::Finishing,
            State::Sharing,
        ] {
            updates.poll(&ctx, state);
            assert!(!session.join("restart").exists());
        }
        updates.poll(&ctx, State::Done);
        assert!(session.join("restart").exists());
        fs::remove_file(session.join("restart")).unwrap();
        fs::remove_dir(session).unwrap();
    }

    #[test]
    fn warning_keeps_restart_manual_even_after_leaving_results() {
        let ctx = Context::default();
        let mut updates = recorder();
        updates.pause_restart();
        updates.status.ready = true;
        for state in [State::Done, State::Setup] {
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| updates.indicator(ui, state));
                updates.poll(ctx, state);
            });
            assert!(label(&output, "Restart now").is_some());
            assert!(!output.viewport_output.values().any(|out| out
                .commands
                .iter()
                .any(|cmd| matches!(cmd, ViewportCommand::Close))));
        }
    }
}
