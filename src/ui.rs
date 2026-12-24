use crate::{
    controls::shortcut,
    encode,
    video::{
        self,
        camera::{self, Cause, Status},
        Feed, Picture,
    },
    App, State, Target,
};
use eframe::egui::{Color32 as C, *};
use std::{path::Path, sync::Arc};

const INK: C = C::from_rgb(29, 32, 48);
const SECOND: C = C::from_rgb(89, 97, 119);
const PURPLE: C = C::from_rgb(87, 73, 200);
const RED: C = C::from_rgb(218, 44, 65);
const SOFT: C = C::from_rgb(239, 239, 248);
const GREEN: C = C::from_rgb(12, 143, 106);
const AMBER: C = C::from_rgb(142, 104, 0);
const ORANGE: C = C::from_rgb(172, 74, 0);
pub fn style(ctx: &Context) {
    let mut v = Visuals::light();
    v.panel_fill = C::WHITE;
    v.override_text_color = Some(INK);
    v.selection.bg_fill = PURPLE;
    v.selection.stroke = Stroke::new(1.5_f32, C::WHITE);
    v.widgets.inactive.bg_fill = SOFT;
    v.widgets.inactive.weak_bg_fill = SOFT;
    v.widgets.hovered.weak_bg_fill = C::from_rgb(227, 226, 248);
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.corner_radius = 7.into();
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(10., 9.);
        s.spacing.button_padding = vec2(10., 6.);
        s.spacing.interact_size.y = 25.;
        s.spacing.icon_width = 17.;
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(14.));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
    });
}
pub fn duration(t: u64) -> String {
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}
pub(super) fn muted(s: impl Into<String>) -> RichText {
    RichText::new(s).size(13.).color(SECOND)
}
fn button(ui: &mut Ui, label: &str, color: C) -> Response {
    let fill = if ui.is_enabled() {
        color
    } else {
        C::from_rgb(178, 181, 196)
    };
    ui.add_sized(
        [ui.available_width(), 46.],
        Button::new(RichText::new(label).strong().color(C::WHITE).size(16.))
            .fill(fill)
            .corner_radius(10),
    )
}
fn choice(ui: &mut Ui, label: &str, width: f32, selected: bool) -> Response {
    ui.add_sized(
        [width, 38.],
        Button::new(
            RichText::new(label)
                .strong()
                .color(if selected { C::WHITE } else { INK }),
        )
        .fill(if selected { PURPLE } else { SOFT })
        .corner_radius(8),
    )
}
#[derive(Default)]
pub struct Texture {
    frame: Option<Arc<Picture>>,
    handle: Option<TextureHandle>,
}
impl Texture {
    fn update(&mut self, ui: &Ui, feed: &Feed, limit: u32) -> Option<(TextureId, video::Size)> {
        let f = feed.latest()?;
        if self.frame.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &f)) {
            let dim = video::fit(f.size, (limit.min(f.size.0), limit.min(f.size.1)));
            let data = video::scale(&f, dim).ok()?;
            let img = ColorImage::from_rgba_unmultiplied([dim.0 as usize, dim.1 as usize], &data);
            if let Some(h) = &mut self.handle {
                h.set(img, TextureOptions::LINEAR)
            } else {
                self.handle = Some(
                    ui.ctx()
                        .load_texture("preview", img, TextureOptions::LINEAR),
                )
            }
            self.frame = Some(f.clone());
        }
        Some((self.handle.as_ref()?.id(), f.size))
    }
}
fn draw_image(p: &Painter, id: TextureId, r: Rect) {
    p.image(
        id,
        r,
        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
        C::WHITE,
    );
}

fn preview_without_screen(
    p: &Painter,
    r: Rect,
    waiting: bool,
    camera: Option<(TextureId, video::Size)>,
) {
    let prompt = if waiting {
        "Waiting for preview…"
    } else {
        "Choose what to record above"
    };
    let caption = if let Some((id, (a, b))) = camera {
        let area = Rect::from_min_max(r.min, r.max - vec2(0., 30.));
        let ratio = (area.width() / a as f32).min(area.height() / b as f32);
        draw_image(
            p,
            id,
            Rect::from_center_size(area.center(), vec2(a as f32, b as f32) * ratio),
        );
        r.center_bottom() - vec2(0., 15.)
    } else {
        let c = r.center() - vec2(0., 20.);
        let col = C::from_rgb(171, 164, 250);
        let stroke = Stroke::new(2_f32, col);
        p.rect_stroke(
            Rect::from_center_size(c, vec2(54., 35.)),
            5,
            stroke,
            StrokeKind::Inside,
        );
        p.line_segment([c + vec2(0., 17.), c + vec2(0., 24.)], stroke);
        p.line_segment([c + vec2(-10., 25.), c + vec2(10., 25.)], stroke);
        p.circle_filled(c, 6., col);
        r.center() + vec2(0., 32.)
    };
    p.text(
        caption,
        Align2::CENTER_CENTER,
        prompt,
        FontId::proportional(15.),
        C::WHITE,
    );
}

fn camera_settings() -> std::io::Result<()> {
    #[cfg(windows)]
    return open::that_detached("ms-settings:privacy-webcam");
    #[cfg(target_os = "macos")]
    return open::that_detached(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera",
    );
    #[cfg(target_os = "linux")]
    std::process::Command::new("gnome-control-center")
        .arg("camera")
        .spawn()
        .map(|mut child| {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
}

fn camera_help(cause: Cause) -> &'static str {
    match cause {
        #[cfg(windows)]
        Cause::Denied => "In Settings, turn on Camera access and Let desktop apps access your camera.",
        #[cfg(target_os = "macos")]
        Cause::Denied => "In System Settings, open Privacy & Security, then Camera. Allow Screen Recorder and reopen it after recording.",
        #[cfg(target_os = "linux")]
        Cause::Denied => "Check camera permissions in your desktop privacy settings and access to /dev/video devices.",
        Cause::Busy => "Close other apps or browser tabs using the webcam, then retry.",
        Cause::Missing | Cause::Disconnected => "Check the cable or reconnect the webcam. The recorder checks again automatically.",
        Cause::Format | Cause::TryingFormat => "The recorder tries the default format if the preferred format fails. Check the webcam driver's supported video modes.",
        Cause::Stalled => "Check the connection. If the driver is blocked, a retry must wait for it to respond.",
        Cause::Unknown | Cause::Interrupted => "Check the connection and camera driver. The device did not report a specific cause.",
    }
}

fn camera_status(ui: &mut Ui, feed: &Feed, details: &mut bool, setup: bool) {
    let status = feed.camera_status();
    if !matches!(status, Status::Issue(_)) {
        *details = false;
    }
    match status {
        Status::Starting => {
            ui.colored_label(AMBER, "Starting webcam…");
        }
        Status::Connected(name) if setup => {
            let name = if name.is_empty() { "Webcam" } else { &name };
            let label = format!("{name} connected");
            ui.add(Label::new(RichText::new(&label).color(GREEN)).truncate())
                .on_hover_text(label);
        }
        Status::Connected(_) => {}
        Status::Issue(error) => {
            let color = match error.cause {
                Cause::Denied | Cause::Missing | Cause::Unknown => RED,
                _ => ORANGE,
            };
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(color, error.cause.message());
                if error.cause == Cause::Denied && ui.link("Open camera settings").clicked() {
                    if let Err(e) = camera_settings() {
                        crate::diagnostic(&format!("Opening camera settings: {e}"));
                        *details = true;
                    }
                }
                if feed.retry_pending() {
                    ui.label(muted("Retry queued"));
                } else if error.cause != Cause::TryingFormat && ui.link("Retry").clicked() {
                    feed.retry_camera();
                }
                if ui.link("View details").clicked() {
                    *details = true;
                }
            });
            Window::new("Webcam details")
                .open(details)
                .collapsible(false)
                .default_width(345.)
                .vscroll(true)
                .show(ui.ctx(), |ui| {
                    let name = feed.camera_name();
                    if !name.is_empty() {
                        ui.strong(name);
                    }
                    ui.colored_label(color, error.cause.message());
                    ui.label(camera_help(error.cause));
                    ui.label(muted("Screen recording can continue without the webcam."));
                    ui.separator();
                    ui.add(
                        Label::new(RichText::new(error.detail).monospace().size(12.))
                            .wrap()
                            .selectable(true),
                    );
                });
        }
    }
}
// Keep the version within reach even when the recording controls need to scroll.
pub(super) fn footer(ctx: &Context, updates: Option<&mut crate::updates::Updates>, state: State) {
    TopBottomPanel::bottom("version")
        .exact_height(44.)
        .show_separator_line(true)
        .frame(
            Frame::new()
                .fill(C::WHITE)
                .inner_margin(Margin::symmetric(20, 8)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(updates) = updates {
                    updates.indicator(ui, state);
                } else {
                    ui.label(muted(format!("v{}", crate::updates::VERSION)));
                }
            });
        });
}

impl App {
    fn browse(&mut self, window: bool) {
        self.filter.clear();
        match crate::platform::sources(window) {
            Ok(mut list) if list.len() == 1 => self.select(list.remove(0)),
            Ok(list) if list.is_empty() => {
                self.error = Some("No matching sources. Open a window and try again.".into())
            }
            Ok(list) => self.picker = Some(list),
            Err(e) => self.error = Some(e.to_string()),
        }
    }
    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(28., 32.), Sense::hover());
            ui.painter()
                .circle_stroke(r.center(), 12., Stroke::new(2.8_f32, RED));
            ui.painter().circle_filled(r.center(), 7., RED);
            ui.label(RichText::new("Screen Recorder").size(21.).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button("Recordings")
                    .on_hover_text(encode::folder().display().to_string())
                    .clicked()
                {
                    let dir = encode::folder();
                    let _ = std::fs::create_dir_all(&dir);
                    self.open(&dir)
                }
            });
        });
        ui.add_space(4.);
    }
    fn picker(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.button("‹  Back").clicked() {
                self.picker = None
            }
            ui.heading("Choose what to record");
        });
        let Some(list) = &self.picker else { return };
        ui.add(
            TextEdit::singleline(&mut self.filter)
                .hint_text("Search")
                .desired_width(f32::INFINITY),
        );
        let mut selected = None;
        ScrollArea::vertical()
            .id_salt("source-list")
            .max_height(455.)
            .show(ui, |ui| {
                for s in list {
                    if !s.name.to_lowercase().contains(&self.filter.to_lowercase()) {
                        continue;
                    }
                    if ui
                        .add_sized([ui.available_width(), 38.], Button::new(&s.name).truncate())
                        .on_hover_text(&s.name)
                        .clicked()
                    {
                        selected = Some(s.clone());
                    }
                }
            });
        if let Some(s) = selected {
            self.select(s)
        }
    }
    fn preview(&mut self, ui: &mut Ui) -> bool {
        let w = ui.available_width();
        let h = (ui.ctx().available_rect().height() - 435.).clamp(165., w * 0.62);
        let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        let p = ui.painter_at(r);
        p.rect_filled(r, 10, C::from_rgb(28, 31, 47));
        let screen = match &self.target {
            Target::Video(_, display) => self.textures[0].update(ui, display, 880),
            _ => None,
        };
        let camera = self
            .camera
            .as_ref()
            .and_then(|f| self.textures[1].update(ui, f, 480));
        let Some((id, size)) = screen else {
            preview_without_screen(&p, r, matches!(self.target, Target::Video(..)), camera);
            return false;
        };
        let (a, b) = video::canvas(size);
        let ratio = (r.width() / a as f32).min(r.height() / b as f32);
        let target = Rect::from_center_size(r.center(), vec2(a as f32, b as f32) * ratio);
        draw_image(&p, id, target);
        if let Some((id, cam)) = camera {
            let o = &mut self.prefs.overlay;
            let (x, y, w, h) = o.bounds((a, b), cam);
            let bounds = Rect::from_min_size(
                target.min + vec2(x as f32, y as f32) * ratio,
                vec2(w as f32, h as f32) * ratio,
            );
            draw_image(&p, id, bounds);
            let grip = Rect::from_center_size(bounds.right_bottom(), vec2(18., 18.));
            let drag = ui
                .interact(bounds, ui.id().with("drag"), Sense::drag())
                .on_hover_cursor(CursorIcon::Grab);
            let resize = ui
                .interact(grip, ui.id().with("resize"), Sense::drag())
                .on_hover_cursor(CursorIcon::ResizeNwSe);
            if resize.dragged() {
                let width = (bounds.width() + resize.drag_delta().x)
                    .clamp(target.width() * 0.04, target.width());
                o.width = width / target.width();
                let (_, _, nw, nh) = o.bounds((a, b), cam);
                o.x = (x as f32 / (a - nw).max(1) as f32).min(1.);
                o.y = (y as f32 / (b - nh).max(1) as f32).min(1.);
            } else if drag.dragged() {
                let d = drag.drag_delta() / ratio;
                o.x = ((x as f32 + d.x) / (a - w).max(1) as f32).clamp(0., 1.);
                o.y = ((y as f32 + d.y) / (b - h).max(1) as f32).clamp(0., 1.);
            }
            p.rect_stroke(bounds, 1, Stroke::new(1_f32, C::WHITE), StrokeKind::Inside);
            p.circle_filled(grip.center(), 5., PURPLE);
            p.circle_stroke(grip.center(), 5., Stroke::new(1.5_f32, C::WHITE));
        }
        true
    }
    fn volume(&mut self, ui: &mut Ui, i: usize) {
        let mut level = self.prefs.levels[i];
        let label = if i == 0 { "Computer" } else { "Microphone" };
        ui.horizontal(|ui| {
            let x = ui.cursor().left();
            ui.checkbox(&mut level.enabled, label);
            ui.add_space((x + 117. - ui.cursor().left()).max(0.));
            let width = (ui.available_width() - 73.).max(65.);
            ui.add_enabled_ui(level.enabled, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.;
                    ui.spacing_mut().slider_width = width;
                    ui.add(
                        Slider::new(&mut level.percent, 0..=500)
                            .show_value(false)
                            .trailing_fill(true),
                    );
                    let (r, _) = ui.allocate_exact_size(vec2(width, 3.), Sense::hover());
                    let peak =
                        self.inputs[i].as_ref().map_or(0., |a| a.track.meter()) * level.gain();
                    ui.painter().rect_filled(r, 2, SOFT);
                    ui.painter().rect_filled(
                        Rect::from_min_size(r.min, vec2(r.width() * peak.min(1.), 3.)),
                        2,
                        if peak >= 1. { RED } else { GREEN },
                    );
                });
                ui.add(
                    DragValue::new(&mut level.percent)
                        .suffix("%")
                        .range(0..=500)
                        .speed(1.),
                );
            });
        });
        let changed = level.enabled != self.prefs.levels[i].enabled;
        self.prefs.levels[i] = level;
        if changed {
            self.audio(i)
        }
    }
    fn setup(&mut self, ui: &mut Ui) {
        let width = (ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.;
        ui.horizontal(|ui| {
            for (label, window) in [("Entire screen", false), ("App window", true)] {
                let selected = matches!(&self.target, Target::Video(s, _) if s.window == window);
                if choice(ui, label, width, selected).clicked() {
                    self.browse(window)
                }
            }
            if choice(
                ui,
                "Audio only",
                width,
                matches!(self.target, Target::Audio),
            )
            .clicked()
            {
                self.set_target(Target::Audio);
            }
        });
        let audio_only = matches!(self.target, Target::Audio);
        let ready = audio_only || self.preview(ui);
        let description = match &self.target {
            Target::Video(source, _) => Some(source.name.as_str()),
            Target::Audio => Some("Screen and webcam are off"),
            Target::None => None,
        };
        if let Some(name) = description {
            let clear = ui
                .horizontal(|ui| {
                    let clicked = ui
                        .small_button("Clear")
                        .on_hover_text("Stop preview and release devices")
                        .clicked();
                    ui.add(Label::new(muted(name)).truncate())
                        .on_hover_text(name);
                    clicked
                })
                .inner;
            if clear {
                self.release();
                self.error = None;
                return;
            }
        } else if self.controls.select {
            ui.label(muted(format!(
                "Select the active window with {}",
                shortcut(9)
            )));
        } else {
            ui.label(muted("Fit the whole picture  •  Up to 1080p at 30 fps"));
        }
        ui.separator();
        self.volume(ui, 0);
        self.volume(ui, 1);
        if audio_only {
            ui.separator();
            self.format_picker(ui);
        } else {
            self.video_options(ui);
        }
        let warning = self.warning();
        if !warning.is_empty() {
            ui.colored_label(AMBER, warning);
        }
        let issue = self.issue();
        if let Some(e) = issue.as_ref().or(self.error.as_ref()) {
            ui.colored_label(RED, e);
        }
        ui.add_enabled_ui(ready && issue.is_none(), |ui| {
            if button(ui, "Start recording", RED).clicked() {
                self.countdown()
            }
        });
        if self.controls.stop {
            ui.vertical_centered(|ui| {
                ui.label(muted(format!("Stop with {}", shortcut(10))));
            });
        }
    }
    fn format_picker(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let x = ui.cursor().left();
            ui.label("File format");
            ui.add_space((x + 117. - ui.cursor().left()).max(0.));
            let width = (ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.;
            for format in encode::AudioFormat::ALL {
                let selected = self.prefs.audio_format == format;
                if choice(ui, format.label(), width, selected).clicked() {
                    self.prefs.audio_format = format;
                }
            }
        });
        ui.label(muted(match self.prefs.audio_format {
            encode::AudioFormat::M4a => "M4A  •  AAC at 160 kbps  •  About 72 MB per hour",
            encode::AudioFormat::Mp3 => "MP3  •  160 kbps  •  About 72 MB per hour",
            encode::AudioFormat::Wav => "WAV  •  Uncompressed  •  About 691 MB per hour",
        }));
    }
    fn video_options(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.checkbox(&mut self.prefs.cursor, "Show cursor").changed() {
                if let Target::Video(s, _) = &self.target {
                    self.select(s.clone())
                }
            }
            let mut enabled = self.camera.is_some();
            if ui
                .checkbox(&mut enabled, "Webcam")
                .on_hover_text("Drag the camera on the preview. Resize using its corner.")
                .changed()
            {
                if let Some(cam) = self.camera.take() {
                    cam.stop();
                    self.camera_details = false;
                    self.textures[1] = Default::default()
                } else {
                    self.camera = Some(camera::webcam())
                }
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.prefs.share, "Create WhatsApp copy");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(muted("Under 60 MB per clip"));
            });
        });
        if let Some(feed) = &self.camera {
            camera_status(ui, feed, &mut self.camera_details, true);
        }
    }
    fn open(&mut self, path: &Path) {
        if let Err(e) = open::that_detached(path) {
            self.error = Some(e.to_string());
        }
    }
    fn result(&mut self, ui: &mut Ui) {
        ui.add_space(30.);
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(60., 60.), Sense::hover());
            let ok = self.saved.as_ref().is_some_and(|saved| !saved.partial);
            ui.painter()
                .circle_filled(r.center(), 29., if ok { GREEN } else { RED });
            if ok {
                let c = r.center();
                ui.painter().add(Shape::line(
                    vec![c + vec2(-12., -1.), c + vec2(-3., 8.), c + vec2(13., -9.)],
                    Stroke::new(4_f32, C::WHITE),
                ));
            } else {
                ui.painter().text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    "!",
                    FontId::proportional(32.),
                    C::WHITE,
                );
            }
            ui.heading(if ok {
                "Recording saved"
            } else if self.saved.is_some() {
                "Partial recording saved"
            } else {
                "Recording interrupted"
            });
            if let Some(saved) = &self.saved {
                if let Some(note) = &saved.note {
                    ui.colored_label(if saved.partial { RED } else { ORANGE }, note);
                }
                let p = saved.path.clone();
                ui.label(muted(p.file_name().unwrap().to_string_lossy()));
                ui.add_space(14.);
                if button(ui, "Open original", INK).clicked() {
                    self.open(&p)
                }
                if self.state == State::Sharing {
                    ui.spinner();
                    ui.label("Preparing and checking share clips…");
                }
                let count = self.clips.len();
                if count > 0 {
                    let label = if count == 1 {
                        "Open share version".into()
                    } else {
                        format!("Show {count} share clips")
                    };
                    if button(ui, &label, PURPLE).clicked() {
                        if count == 1 {
                            self.open(&self.clips[0].clone())
                        } else {
                            self.open(&encode::folder())
                        }
                    }
                    ui.label(muted("Ready for WhatsApp  •  Under 60 MB per clip"));
                }
            }
            if let Some(e) = &self.error {
                ui.colored_label(RED, e);
            }
            ui.add_space(8.);
            if ui.button("Open folder").clicked() {
                self.open(&encode::folder())
            }
            if self.state == State::Done && ui.button("New recording").clicked() {
                self.saved = None;
                self.error = None;
                self.clips.clear();
                self.state = State::Setup;
            }
        });
    }
    pub fn draw(&mut self, ctx: &Context) {
        footer(ctx, self.updates.as_mut(), self.state);
        CentralPanel::default()
            .frame(Frame::new().fill(C::WHITE).inner_margin(Margin {
                bottom: 0,
                ..Margin::same(20)
            }))
            .show(ctx, |ui| {
                self.header(ui);
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.state {
                        State::Setup if self.picker.is_some() => self.picker(ui),
                        State::Setup => self.setup(ui),
                        State::Sharing | State::Done => self.result(ui),
                        state => {
                            ui.add_space(88.);
                            ui.vertical_centered(|ui| {
                                let (title, sub) = match state {
                                    State::Recording(t) => {
                                        ("Recording", duration(t.elapsed().as_secs()))
                                    }
                                    State::Countdown(t) => (
                                        "Starting in",
                                        3u64.saturating_sub(t.elapsed().as_secs()).to_string(),
                                    ),
                                    State::Starting => ("Starting recording…", String::new()),
                                    _ => ("Saving original…", String::new()),
                                };
                                let warning = self.warning();
                                if warning.is_empty()
                                    && matches!(state, State::Recording(_))
                                    && self.camera.as_ref().is_none_or(|cam| {
                                        matches!(cam.camera_status(), Status::Connected(_))
                                    })
                                {
                                    ui.heading(RichText::new(title).color(GREEN));
                                } else {
                                    ui.heading(title);
                                    if !warning.is_empty() {
                                        ui.colored_label(AMBER, warning);
                                    }
                                }
                                if let Some(feed) = &self.camera {
                                    camera_status(ui, feed, &mut self.camera_details, false);
                                }
                                ui.label(RichText::new(sub).size(48.).color(RED));
                                match &self.target {
                                    Target::Video(s, _) => {
                                        ui.label(muted(&s.name));
                                    }
                                    Target::Audio => {
                                        ui.label(muted(format!(
                                            "Audio only  •  {}",
                                            self.prefs.audio_format.label()
                                        )));
                                    }
                                    Target::None => {}
                                }
                                ui.add_space(30.);
                                if state == State::Finishing {
                                    ui.spinner();
                                } else if button(
                                    ui,
                                    if matches!(state, State::Countdown(_)) {
                                        "Cancel"
                                    } else {
                                        "Stop recording"
                                    },
                                    RED,
                                )
                                .clicked()
                                {
                                    self.halt()
                                }
                                if self.controls.stop {
                                    ui.label(muted(format!("Stop with {}", shortcut(10))));
                                }
                            });
                        }
                    });
            });
    }
}

#[test]
fn audio_setup_releases_video_and_preserves_the_format() {
    use crate::{audio::Input, encode::AudioFormat, Event, Preferences, Source};
    use eframe::egui;

    let ctx = Context::default();
    let mut app = App::with_controls(ctx.clone(), Preferences::default(), |_| Default::default());
    let draw = |app: &mut App, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(440., 560.))),
                events,
                ..Default::default()
            },
            |ctx| app.draw(ctx),
        )
    };
    let label = |output: &FullOutput, text: &str| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Text(t) if t.galley.text() == text => Some(t.pos + t.galley.size() / 2.),
            _ => None,
        })
    };
    let click = |app: &mut App, name: &str| {
        let pos = label(&draw(app, vec![]), name).unwrap_or_else(|| panic!("Missing {name}"));
        assert!(pos.x < 440. && pos.y < 516., "{name} at {pos:?}");
        for pressed in [true, false] {
            draw(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    };

    let screen = Feed::default();
    let camera = Feed::default();
    let video = || {
        Target::Video(
            Source {
                name: "Example screen".into(),
                #[cfg(windows)]
                pid: 0,
                id: 0,
                window: false,
            },
            screen.clone(),
        )
    };
    app.inputs[0] = Some(Input::silent());
    app.set_target(video());
    app.camera = Some(camera.clone());
    click(&mut app, "Audio only");
    assert!(screen.stopped() && camera.stopped());
    assert!(matches!(app.target, Target::Audio) && app.camera.is_none());
    let output = draw(&mut app, vec![]);
    for text in ["File format", "Computer", "Microphone", "M4A", "MP3", "WAV"] {
        assert!(label(&output, text).is_some(), "{text}");
    }
    for text in ["Webcam", "Show cursor", "Create WhatsApp copy"] {
        assert!(label(&output, text).is_none(), "{text}");
    }
    app.prefs.levels[0].percent = 0;
    click(&mut app, "Start recording");
    assert!(app.state == State::Setup);
    app.prefs.levels[0].percent = 80;
    assert!(app.issue().is_none());
    click(&mut app, "WAV");
    click(&mut app, "Start recording");
    assert!(matches!(app.state, State::Countdown(_)) && app.encoder.is_none());
    let saved: Preferences =
        serde_json::from_slice(&std::fs::read(crate::config()).unwrap()).unwrap();
    assert_eq!(saved.audio_format, AudioFormat::Wav);
    assert_eq!(saved.levels[0].percent, 80);
    app.halt();
    assert!(app.state == State::Setup && matches!(app.target, Target::Audio));

    // The normal video sharing preference must not trigger an export for audio.
    assert!(app.prefs.share);
    app.tx.send(Event::Finishing);
    app.tx.send(Event::Saved(encode::Saved {
        path: "test.wav".into(),
        video_frames: None,
        note: None,
        partial: false,
    }));
    app.events(&ctx);
    assert!(app.state == State::Done && app.clips.is_empty());
    assert!(app.inputs.iter().all(Option::is_none));
    click(&mut app, "New recording");
    app.prefs.levels[0].enabled = false;
    app.set_target(video());
    let output = draw(&mut app, vec![]);
    assert!(label(&output, "Create WhatsApp copy").is_some() && app.prefs.share);
    assert!(label(&output, "File format").is_none());
}

#[test]
fn webcam_controls_follow_the_camera_state() {
    let ctx = Context::default();
    style(&ctx);
    let feed = Feed::default();
    let mut details = false;
    let mut labels = || {
        let output = ctx.run(Default::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.set_width(440.);
                camera_status(ui, &feed, &mut details, true);
            });
        });
        output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(labels(), "Starting webcam…");
    feed.camera_offline(camera::Failure::driver(
        "Opening",
        nokhwa::NokhwaError::OpenStreamError("0x80070005".into()),
    ));
    let denied = labels();
    for label in [
        "Camera access denied",
        "Open camera settings",
        "Retry",
        "View details",
    ] {
        assert!(denied.contains(label), "{denied}");
    }
    feed.camera_offline(camera::Failure::disconnected());
    let disconnected = labels();
    assert!(disconnected.contains("Webcam disconnected"));
    assert!(!disconnected.contains("Open camera settings"));
    feed.camera_frame((1, 1), vec![255; 4]);
    assert_eq!(labels(), "Webcam connected");
}

#[test]
fn webcam_preview_keeps_the_screen_prompt_and_aspect_ratio() {
    let ctx = Context::default();
    let id = TextureId::User(1);
    let area = Rect::from_min_size(pos2(10., 20.), vec2(440., 230.));
    let output = ctx.run(Default::default(), |ctx| {
        preview_without_screen(&ctx.debug_painter(), area, false, Some((id, (640, 480))));
    });
    let image = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Mesh(m) if m.texture_id == id => Some(m.calc_bounds()),
            _ => None,
        })
        .expect("camera preview");
    assert!((image.aspect_ratio() - 4. / 3.).abs() < 0.001);
    assert!(image.bottom() <= area.bottom() - 30.);
    assert!(output.shapes.iter().any(|s| matches!(
        &s.shape, Shape::Text(t) if t.galley.text() == "Choose what to record above"
    )));
}
