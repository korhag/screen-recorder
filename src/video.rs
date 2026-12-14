use anyhow::{bail, Result};
use fast_image_resize::{
    images::{Image, ImageRef},
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub type Size = (u32, u32);
pub struct Picture {
    pub size: Size,
    pub data: Vec<u8>,
}
#[derive(Clone, Default)]
pub struct Feed {
    frame: Arc<Mutex<Option<Arc<Picture>>>>,
    error: Arc<Mutex<Option<String>>>,
    stopped: Arc<AtomicBool>,
    pub live: Arc<AtomicBool>,
}
impl Feed {
    pub fn push(&self, size: Size, data: Vec<u8>) {
        if size.0 > 0 && size.1 > 0 && data.len() == size.0 as usize * size.1 as usize * 4 {
            *self.frame.lock().unwrap() = Some(Arc::new(Picture { size, data }));
        }
    }
    pub fn latest(&self) -> Option<Arc<Picture>> {
        self.frame.lock().unwrap().clone()
    }
    pub fn fail(&self, why: impl ToString) {
        *self.error.lock().unwrap() = Some(why.to_string())
    }
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    pub fn interval(&self) -> Duration {
        Duration::from_millis(if self.live.load(Ordering::Relaxed) {
            30
        } else {
            80
        })
    }
    pub fn run(f: impl FnOnce(Self) -> Result<()> + Send + 'static) -> Self {
        let feed = Self::default();
        let sender = feed.clone();
        thread::spawn(move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(sender.clone())));
            if !sender.stopped() && sender.error().is_none() {
                sender.fail(match result {
                    Ok(Err(e)) => format!("{e:#}"),
                    Ok(Ok(())) => "Source closed".into(),
                    Err(_) => "Capture interrupted. Try another source.".into(),
                })
            }
        });
        feed
    }
}

pub fn webcam() -> Feed {
    use nokhwa::{pixel_format::RgbAFormat, utils::*, Camera};
    Feed::run(|out| {
        #[cfg(target_os = "macos")]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            nokhwa::nokhwa_initialize(move |granted| {
                let _ = tx.send(granted);
            });
            if !rx.recv_timeout(Duration::from_secs(90))? {
                bail!("Grant camera access in System Settings")
            }
            if out.stopped() {
                return Ok(());
            }
        }
        let want = CameraFormat::new(Resolution::new(640, 480), FrameFormat::MJPEG, 30);
        let request = RequestedFormat::new::<RgbAFormat>(RequestedFormatType::Closest(want));
        let mut cam = Camera::new(CameraIndex::Index(0), request).or_else(|_| {
            Camera::new(
                CameraIndex::Index(0),
                RequestedFormat::new::<RgbAFormat>(RequestedFormatType::None),
            )
        })?;
        cam.open_stream()?;
        let mut last = Instant::now() - Duration::from_secs(1);
        while !out.stopped() {
            let frame = cam.frame()?;
            if last.elapsed() >= out.interval() {
                last = Instant::now();
                let img = frame.decode_image::<RgbAFormat>()?;
                out.push(img.dimensions(), img.into_raw());
            }
        }
        Ok(())
    })
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Overlay {
    pub x: f32,
    pub y: f32,
    pub width: f32,
}
impl Default for Overlay {
    fn default() -> Self {
        Self {
            x: 0.97,
            y: 0.96,
            width: 0.22,
        }
    }
}
impl Overlay {
    // Position is a fraction of the free space, so a corner stays anchored on resize.
    pub fn bounds(self, (w, h): Size, (cw, ch): Size) -> (u32, u32, u32, u32) {
        let max = (w as f32 * self.width.clamp(0.04, 1.)).round() as u32;
        let (a, b) = fit((cw, ch), (max.max(1), h));
        (
            ((w - a) as f32 * self.x.clamp(0., 1.)).round() as u32,
            ((h - b) as f32 * self.y.clamp(0., 1.)).round() as u32,
            a,
            b,
        )
    }
}
pub fn fit((w, h): Size, (mw, mh): Size) -> Size {
    let s = (mw as f64 / w as f64).min(mh as f64 / h as f64);
    (
        (w as f64 * s).round().max(1.) as u32,
        (h as f64 * s).round().max(1.) as u32,
    )
}
pub fn canvas((w, h): Size) -> Size {
    let limit = if w >= h { (1920, 1080) } else { (1080, 1920) };
    let (a, b) = fit((w, h), (w.min(limit.0), h.min(limit.1)));
    ((a + 1).max(16) & !1, (b + 1).max(16) & !1)
}
pub fn scale(src: &Picture, size: Size) -> Result<Vec<u8>> {
    let (w, h) = src.size;
    if size == src.size {
        return Ok(src.data.clone());
    }
    let img = ImageRef::new(w, h, &src.data, PixelType::U8x4)?;
    let mut out = Image::new(size.0, size.1, PixelType::U8x4);
    Resizer::new().resize(
        &img,
        &mut out,
        &ResizeOptions::new()
            .use_alpha(false)
            .resize_alg(ResizeAlg::Interpolation(FilterType::Bilinear)),
    )?;
    Ok(out.into_vec())
}
fn blit(
    out: &mut [u8],
    width: u32,
    src: &Picture,
    (x, y, w, h): (u32, u32, u32, u32),
) -> Result<()> {
    if w + x > width {
        bail!("Image exceeds output width")
    }
    let data = scale(src, (w, h))?;
    for (i, row) in data.chunks_exact(w as usize * 4).enumerate() {
        let offset = ((i + y as usize) * width as usize + x as usize) * 4;
        out[offset..offset + row.len()].copy_from_slice(row);
    }
    Ok(())
}
pub fn compose(
    src: &Picture,
    cam: Option<&Picture>,
    overlay: Overlay,
    (w, h): Size,
) -> Result<Vec<u8>> {
    let mut out = if src.size == (w, h) {
        src.data.clone()
    } else {
        let mut out = vec![0; w as usize * h as usize * 4];
        let (a, b) = fit(src.size, (w, h));
        blit(&mut out, w, src, ((w - a) / 2, (h - b) / 2, a, b))?;
        out
    };
    if let Some(c) = cam {
        blit(&mut out, w, c, overlay.bounds((w, h), c.size))?
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fits() {
        for (s, expected) in [
            ((3840, 2160), (1920, 1080)),
            ((2160, 3840), (1080, 1920)),
            ((5120, 1440), (1920, 540)),
            ((511, 259), (512, 260)),
        ] {
            assert_eq!(canvas(s), expected)
        }
    }
    #[test]
    fn no_crop() {
        let pic = Picture {
            size: (2, 1),
            data: vec![255, 0, 0, 255, 0, 255, 0, 255],
        };
        let out = compose(&pic, None, Overlay::default(), (4, 4)).unwrap();
        assert_eq!(&out[16..19], &[255, 0, 0]);
        assert_eq!(&out[28..31], &[0, 255, 0]);
        assert_eq!(&out[..16], &[0; 16]);
    }
    #[test]
    fn overlay_fits() {
        assert_eq!(
            Overlay {
                x: 1.,
                y: 1.,
                width: 0.5
            }
            .bounds((800, 400), (200, 100)),
            (400, 200, 400, 200)
        )
    }
}
