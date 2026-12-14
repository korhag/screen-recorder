use crate::{
    video::{canvas, Feed},
    Source,
};
use anyhow::{Context, Result};
use core_foundation_sys::{
    array::{CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef},
    base::CFRelease,
    dictionary::CFDictionaryGetValue,
    number::{kCFNumberSInt32Type, CFNumberGetValue},
    string::CFStringRef,
};
use screencapturekit::{
    cv::CVPixelBufferLockFlags, prelude::*, stream::delegate_trait::StreamCallbacks,
};
use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

pub fn sources(window: bool) -> Result<Vec<Source>> {
    let content = SCShareableContent::get()
        .context("Allow Screen Recording in System Settings and relaunch")?;
    if window {
        Ok(content
            .windows()
            .into_iter()
            .filter_map(|w| {
                let app = w.owning_application()?;
                if !w.is_on_screen()
                    || w.window_layer() != 0
                    || app.process_id() as u32 == std::process::id()
                {
                    return None;
                }
                let title = w.title().unwrap_or_default();
                Some(Source {
                    window,
                    id: w.window_id() as usize,
                    name: format!("{}   {}", app.application_name(), title),
                })
            })
            .collect())
    } else {
        Ok(content
            .displays()
            .into_iter()
            .enumerate()
            .map(|(i, d)| Source {
                window,
                id: d.display_id() as usize,
                name: format!("Display {}    {} × {}", i + 1, d.width(), d.height()),
            })
            .collect())
    }
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative: u32) -> CFArrayRef;
    static kCGWindowNumber: CFStringRef;
    static kCGWindowLayer: CFStringRef;
}
pub fn active() -> Option<Source> {
    let list = sources(true).ok()?;
    // Core Graphics returns on-screen windows in front-to-back order. Only use the
    // first normal window, even when it is not eligible for capture.
    unsafe {
        let array = CGWindowListCopyWindowInfo(1, 0);
        if array.is_null() {
            return None;
        }
        let mut result = None;
        for i in 0..CFArrayGetCount(array) {
            let dict = CFArrayGetValueAtIndex(array, i);
            let number = |k: CFStringRef| {
                let n = CFDictionaryGetValue(dict.cast(), k.cast());
                let mut v = 0i32;
                if n.is_null()
                    || !CFNumberGetValue(n.cast(), kCFNumberSInt32Type, (&mut v as *mut i32).cast())
                {
                    None
                } else {
                    Some(v)
                }
            };
            if number(kCGWindowLayer) == Some(0) {
                result = number(kCGWindowNumber)
                    .and_then(|id| list.iter().find(|s| s.id == id as usize).cloned());
                break;
            }
        }
        CFRelease(array.cast());
        result
    }
}
struct Frames(Feed, Mutex<Option<Instant>>);
impl SCStreamOutputTrait for Frames {
    fn did_output_sample_buffer(&self, sample: CMSampleBuffer, _: SCStreamOutputType) {
        let Some(pb) = sample.pixel_buffer() else {
            return;
        };
        let mut last = self.1.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < self.0.interval()) {
            return;
        }
        let Ok(lock) = pb.lock(CVPixelBufferLockFlags::READ_ONLY) else {
            return;
        };
        // The pixel buffer remains locked until after we copy its packed BGRA rows.
        let Some(bytes) = (unsafe { lock.as_slice() }) else {
            return;
        };
        let (w, h) = (pb.width() as usize, pb.height() as usize);
        let mut data = Vec::with_capacity(w * h * 4);
        for row in bytes.chunks_exact(pb.bytes_per_row() as usize).take(h) {
            for p in row[..w * 4].chunks_exact(4) {
                data.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        self.0.push((w as u32, h as u32), data);
        *last = Some(Instant::now());
    }
}
pub fn start(s: Source, cursor: bool) -> Feed {
    Feed::run(move |feed| {
        let content = SCShareableContent::get()?;
        let (filter, size) = if s.window {
            let win = content
                .windows()
                .into_iter()
                .find(|w| w.window_id() as usize == s.id)
                .context("Window closed")?;
            let size = win.frame().size;
            (
                SCContentFilter::create().with_window(&win).build()?,
                (size.width as u32, size.height as u32),
            )
        } else {
            let display = content
                .displays()
                .into_iter()
                .find(|d| d.display_id() as usize == s.id)
                .context("Display disconnected")?;
            let own = content
                .windows()
                .into_iter()
                .filter(|w| {
                    w.owning_application()
                        .is_some_and(|a| a.process_id() as u32 == std::process::id())
                })
                .collect::<Vec<_>>();
            (
                SCContentFilter::create()
                    .with_display(&display)
                    .with_excluding_windows(&own.iter().collect::<Vec<_>>())
                    .build()?,
                (display.width(), display.height()),
            )
        };
        let (w, h) = canvas(size);
        let config = SCStreamConfiguration::new()
            .with_width(w)
            .with_height(h)
            .with_pixel_format(PixelFormat::BGRA)
            .with_shows_cursor(cursor)
            .with_scales_to_fit(true)
            .with_minimum_frame_interval(&CMTime::new(1, 30))
            .with_preserves_aspect_ratio(true)?;
        let err = feed.clone();
        let delegate = StreamCallbacks::new().on_error(move |e| err.fail(e));
        let mut stream = SCStream::new_with_delegate(&filter, &config, delegate)?;
        stream.add_output_handler(
            Frames(feed.clone(), Mutex::new(None)),
            SCStreamOutputType::Screen,
        )?;
        stream.start_capture()?;
        while !feed.stopped() && feed.error().is_none() {
            thread::sleep(Duration::from_millis(60))
        }
        let _ = stream.stop_capture();
        Ok(())
    })
}
