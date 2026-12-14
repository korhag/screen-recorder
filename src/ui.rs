use crate::{
    controls::shortcut,
    encode,
    video::{self, Feed, Picture},
    App, Source, State,
};
use eframe::egui::{Color32 as C, *};
use std::{path::Path, sync::Arc};

const INK: C = C::from_rgb(29, 32, 48);
const SECOND: C = C::from_rgb(89, 97, 119);
const PURPLE: C = C::from_rgb(87, 73, 200);
const RED: C = C::from_rgb(218, 44, 65);
const SOFT: C = C::from_rgb(239, 239, 248);
const GREEN: C = C::from_rgb(12, 143, 106);
pub fn style(ctx: &Context) {
    let mut v = Visuals::light();
    v.panel_fill = C::WHITE;
    v.override_text_color = Some(INK);
    v.selection.bg_fill = PURPLE;
    v.selection.stroke = Stroke::new(1.5, C::WHITE);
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
fn muted(s: impl Into<String>) -> RichText {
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
                .circle_stroke(r.center(), 12., Stroke::new(2.8, RED));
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
        let h = (ui.ctx().screen_rect().height() - 445.).clamp(165., w * 0.62);
        let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        let p = ui.painter_at(r);
        p.rect_filled(r, 10, C::from_rgb(28, 31, 47));
        let screen = self
            .display
            .as_ref()
            .and_then(|f| self.textures[0].update(ui, f, 880));
        let camera = self
            .camera
            .as_ref()
            .and_then(|f| self.textures[1].update(ui, f, 480));
        let Some((id, size)) = screen else {
            let c = r.center() - vec2(0., 20.);
            let col = C::from_rgb(171, 164, 250);
            let stroke = Stroke::new(2., col);
            p.rect_stroke(
                Rect::from_center_size(c, vec2(54., 35.)),
                5,
                stroke,
                StrokeKind::Inside,
            );
            p.line_segment([c + vec2(0., 17.), c + vec2(0., 24.)], stroke);
            p.line_segment([c + vec2(-10., 25.), c + vec2(10., 25.)], stroke);
            p.circle_filled(c, 6., col);
            p.text(
                r.center() + vec2(0., 32.),
                Align2::CENTER_CENTER,
                if self.source.is_some() {
                    "Waiting for preview…"
                } else {
                    "Choose a screen or window above"
                },
                FontId::proportional(15.),
                C::WHITE,
            );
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
            p.rect_stroke(bounds, 1, Stroke::new(1., C::WHITE), StrokeKind::Inside);
            p.circle_filled(grip.center(), 5., PURPLE);
            p.circle_stroke(grip.center(), 5., Stroke::new(1.5, C::WHITE));
        }
        self.camera.is_none() || camera.is_some()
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
        let width = (ui.available_width() - 10.) / 2.;
        ui.horizontal(|ui| {
            for window in [false, true] {
                let selected = self.source.as_ref().is_some_and(|s| s.window == window);
                let label = if window {
                    "App window"
                } else {
                    "Entire screen"
                };
                if ui
                    .add_sized(
                        [width, 38.],
                        Button::new(RichText::new(label).strong().color(if selected {
                            C::WHITE
                        } else {
                            INK
                        }))
                        .fill(if selected { PURPLE } else { SOFT })
                        .corner_radius(8),
                    )
                    .clicked()
                {
                    self.browse(window)
                }
            }
        });
        let ready = self.preview(ui);
        if let Some(Source { name, .. }) = &self.source {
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
        ui.horizontal(|ui| {
            if ui.checkbox(&mut self.prefs.cursor, "Show cursor").changed() {
                if let Some(s) = self.source.clone() {
                    self.select(s)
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
                    self.textures[1] = Default::default()
                } else {
                    self.camera = Some(video::webcam())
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
    fn open(&mut self, path: &Path) {
        if let Err(e) = open::that_detached(path) {
            self.error = Some(e.to_string());
        }
    }
    fn result(&mut self, ui: &mut Ui) {
        ui.add_space(30.);
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(60., 60.), Sense::hover());
            let ok = self.original.is_some();
            ui.painter()
                .circle_filled(r.center(), 29., if ok { GREEN } else { RED });
            if ok {
                let c = r.center();
                ui.painter().add(Shape::line(
                    vec![c + vec2(-12., -1.), c + vec2(-3., 8.), c + vec2(13., -9.)],
                    Stroke::new(4., C::WHITE),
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
            } else {
                "Recording interrupted"
            });
            if let Some(p) = self.original.clone() {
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
                self.original = None;
                self.error = None;
                self.clips.clear();
                self.state = State::Setup;
            }
        });
    }
    pub fn draw(&mut self, ctx: &Context) {
        CentralPanel::default()
            .frame(Frame::new().fill(C::WHITE).inner_margin(20))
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
                                ui.heading(title);
                                ui.label(RichText::new(sub).size(48.).color(RED));
                                if let Some(s) = &self.source {
                                    ui.label(muted(&s.name));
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
