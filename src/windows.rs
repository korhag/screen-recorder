use crate::{video::Feed, Source};
use anyhow::{ensure, Result};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows_capture::{
    capture::{Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    monitor::Monitor,
    settings::*,
    window::Window,
};

fn window(w: Window) -> Option<Source> {
    let name = w.title().ok()?;
    if name.trim().is_empty() || w.process_id().ok()? == std::process::id() || !w.is_valid() {
        return None;
    }
    Some(Source {
        name,
        pid: w.process_id().ok()?,
        id: w.as_raw_hwnd() as usize,
        window: true,
    })
}
pub fn sources(windows: bool) -> Result<Vec<Source>> {
    if windows {
        return Ok(Window::enumerate()?
            .into_iter()
            .filter_map(window)
            .collect());
    }
    Ok(Monitor::enumerate()?
        .into_iter()
        .enumerate()
        .map(|(i, m)| Source {
            name: format!(
                "Display {}    {} × {}",
                i + 1,
                m.width().unwrap_or(0),
                m.height().unwrap_or(0)
            ),
            pid: 0,
            id: m.as_raw_hmonitor() as usize,
            window: false,
        })
        .collect())
}
pub fn active() -> Option<Source> {
    window(Window::foreground().ok()?)
}

struct Capture {
    out: Feed,
    last: Instant,
    buf: Vec<u8>,
}
impl GraphicsCaptureApiHandler for Capture {
    type Flags = Feed;
    type Error = anyhow::Error;
    fn new(ctx: Context<Feed>) -> Result<Self> {
        Ok(Self {
            out: ctx.flags,
            last: Instant::now() - Duration::from_secs(1),
            buf: Vec::new(),
        })
    }
    fn on_frame_arrived(&mut self, f: &mut Frame, _: InternalCaptureControl) -> Result<()> {
        if self.last.elapsed() < self.out.interval() {
            return Ok(());
        }
        self.last = Instant::now();
        let size = (f.width(), f.height());
        let frame = f.buffer()?;
        self.out
            .push(size, frame.as_nopadding_buffer(&mut self.buf).to_vec());
        Ok(())
    }
    fn on_closed(&mut self) -> Result<()> {
        self.out.fail("The selected source closed.");
        Ok(())
    }
}
pub fn start(s: Source, cursor: bool) -> Feed {
    Feed::run(move |feed| {
        let mouse = if cursor {
            CursorCaptureSettings::WithCursor
        } else {
            CursorCaptureSettings::WithoutCursor
        };
        macro_rules! capture {
            ($source:expr) => {
                Capture::start_free_threaded(Settings::new(
                    $source,
                    mouse,
                    DrawBorderSettings::Default,
                    SecondaryWindowSettings::Default,
                    MinimumUpdateIntervalSettings::Default,
                    DirtyRegionSettings::Default,
                    ColorFormat::Rgba8,
                    feed.clone(),
                ))
                .map_err(|e| anyhow::anyhow!("{e}"))?
            };
        }
        let control = if s.window {
            let w = Window::from_raw_hwnd(s.id as _);
            ensure!(
                w.is_valid() && w.process_id()? == s.pid,
                "Window changed. Please select it again."
            );
            capture!(w)
        } else {
            capture!(Monitor::from_raw_hmonitor(s.id as _))
        };
        while !feed.stopped() && !control.is_finished() && feed.error().is_none() {
            // A minimized target can stop emitting frames without closing the stream.
            if s.window
                && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(s.id as _) } != 0
            {
                feed.fail("The selected window was minimized. Restore it and select it again.");
                break;
            }
            thread::sleep(Duration::from_millis(60));
        }
        control.stop().map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(())
    })
}
