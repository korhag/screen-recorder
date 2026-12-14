#![cfg_attr(windows, windows_subsystem = "windows")]
use eframe::egui::*;
struct Card;
impl eframe::App for Card {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let t = ctx.input(|i| i.time);
        CentralPanel::default().show(ctx, |ui| {
            let r = ui.max_rect();
            let p = ui.painter();
            p.rect_stroke(
                r,
                5,
                Stroke::new(5., Color32::LIGHT_GREEN),
                StrokeKind::Inside,
            );
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                format!("Capture check    {t:05.1}"),
                FontId::proportional(32.),
                Color32::WHITE,
            );
            p.circle_filled(
                r.left_top() + vec2(20. + (r.width() - 40.) * (0.5 + 0.49 * t.sin() as f32), 40.),
                12.,
                Color32::LIGHT_BLUE,
            );
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }
}
fn main() -> eframe::Result {
    eframe::run_native(
        "Recorder Test Card",
        eframe::NativeOptions {
            viewport: ViewportBuilder::default().with_inner_size([630., 310.]),
            ..Default::default()
        },
        Box::new(|_| Ok(Box::new(Card))),
    )
}
