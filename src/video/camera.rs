use super::{Feed, Size};
use nokhwa::{pixel_format::RgbAFormat, utils::*, Camera, NokhwaError};
use std::{
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Missing,
    Denied,
    Busy,
    Disconnected,
    Format,
    TryingFormat,
    Stalled,
    Interrupted,
    Unknown,
}

impl Cause {
    pub fn message(self) -> &'static str {
        match self {
            Self::Missing => "No webcam found. Check your connection.",
            Self::Denied => "Camera access denied. Check privacy settings.",
            Self::Busy => "Webcam is in use by another application.",
            Self::Disconnected => "Webcam disconnected. Reconnecting…",
            Self::TryingFormat => "Camera format unsupported. Trying another format…",
            Self::Format => "Camera format unsupported.",
            Self::Stalled => "Webcam is not responding.",
            Self::Interrupted => "Webcam capture interrupted. Reconnecting…",
            Self::Unknown => "Could not start webcam.",
        }
    }

    fn classify(reason: &str) -> Self {
        let reason = reason.to_lowercase();
        // Windows appends the HRESULT even when the OS message is localized.
        let code = |codes: &[&str]| {
            reason
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| codes.contains(&word))
        };
        let has = |phrases: &[&str]| phrases.iter().any(|p| reason.contains(p));
        if code(&["0x80070005", "0x800704ec"])
            || has(&[
                "access is denied",
                "access denied",
                "permission denied",
                "e_accessdenied",
                "not authorized to use",
            ])
        {
            Self::Denied
        } else if code(&["0x80070020", "0x800700aa", "0x80070964", "0xc00d3ea3"])
            || has(&[
                "device or resource busy",
                "device is busy",
                "already in use",
                "in use by another",
            ])
        {
            Self::Busy
        } else if code(&["0x8007048f", "0xc00d3ea2"])
            || has(&[
                "device disconnected",
                "device is not connected",
                "no such device",
            ])
        {
            Self::Disconnected
        } else if code(&["0xc00dabe0"]) || reason == "no device" {
            Self::Missing
        } else if code(&["0xc00d36b4"])
            || has(&[
                "failed to fulfill requested format",
                "unsupported format",
                "unsupported pixel format",
                "format not supported",
            ])
        {
            Self::Format
        } else {
            Self::Unknown
        }
    }
}

#[derive(Debug, Clone)]
pub struct Failure {
    pub cause: Cause,
    pub detail: String,
}

impl Failure {
    pub(crate) fn disconnected() -> Self {
        Self {
            cause: Cause::Disconnected,
            detail: "The selected webcam is no longer in the device list.".into(),
        }
    }

    pub(crate) fn driver(stage: &str, e: NokhwaError) -> Self {
        // Avoid treating device names or requested property values as error evidence.
        let cause = match &e {
            NokhwaError::OpenDeviceError(_, reason)
            | NokhwaError::InitializeError { error: reason, .. }
            | NokhwaError::SetPropertyError { error: reason, .. }
            | NokhwaError::GetPropertyError { error: reason, .. }
            | NokhwaError::ProcessFrameError { error: reason, .. } => Cause::classify(reason),
            _ => Cause::classify(&e.to_string()),
        };
        Self {
            cause,
            detail: format!("{stage} — {e}"),
        }
    }
}

#[derive(Debug)]
pub enum Status {
    Starting,
    Connected(String),
    Issue(Failure),
}

pub(super) struct Monitor {
    name: String,
    attempt: Instant,
    last_frame: Option<Instant>,
    failure: Option<Failure>,
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            name: String::new(),
            attempt: Instant::now(),
            last_frame: None,
            failure: None,
        }
    }
}

impl Monitor {
    pub(super) fn stale(&self, now: Instant) -> bool {
        self.last_frame
            .is_some_and(|t| now.duration_since(t) > Duration::from_secs(2))
    }

    fn status(&self, now: Instant) -> Status {
        let stalled = |msg: &str| {
            Status::Issue(Failure {
                cause: Cause::Stalled,
                detail: msg.into(),
            })
        };
        if self.stale(now) {
            stalled("The camera stopped sending frames for more than two seconds.")
        } else if self.last_frame.is_some() {
            Status::Connected(self.name.clone())
        } else if now.duration_since(self.attempt) >= Duration::from_secs(5) {
            stalled("The camera has not delivered its first frame after five seconds.")
        } else if let Some(error) = &self.failure {
            Status::Issue(error.clone())
        } else {
            Status::Starting
        }
    }
}

impl Feed {
    pub fn camera_status(&self) -> Status {
        self.camera.lock().unwrap().status(Instant::now())
    }

    pub fn camera_name(&self) -> String {
        self.camera.lock().unwrap().name.clone()
    }

    pub fn retry_camera(&self) {
        self.retry.store(true, Ordering::Release);
    }

    pub fn retry_pending(&self) -> bool {
        self.retry.load(Ordering::Acquire)
    }

    pub(crate) fn camera_offline(&self, mut error: Failure) {
        let mut monitor = self.camera.lock().unwrap();
        if monitor.last_frame.is_some() && error.cause == Cause::Unknown {
            error.cause = Cause::Interrupted;
        }
        *self.frame.lock().unwrap() = None;
        monitor.last_frame = None;
        monitor.failure = Some(error);
        monitor.attempt = Instant::now();
    }

    pub(crate) fn camera_frame(&self, size: Size, data: Vec<u8>) {
        let mut monitor = self.camera.lock().unwrap();
        self.push(size, data);
        monitor.last_frame = Some(Instant::now());
        monitor.failure = None;
        self.retry.store(false, Ordering::Release);
    }
}

fn camera_key(info: &nokhwa::utils::CameraInfo) -> String {
    #[cfg(target_os = "linux")]
    if let Ok(index) = info.index().as_index() {
        let path = std::path::PathBuf::from(format!("/dev/video{index}"));
        for dir in ["/dev/v4l/by-id", "/dev/v4l/by-path"] {
            if let Ok(links) = std::fs::read_dir(dir) {
                if let Some(link) = links
                    .flatten()
                    .find(|link| link.path().canonicalize().ok().as_ref() == Some(&path))
                {
                    return link.path().to_string_lossy().into_owned();
                }
            }
        }
    }
    if !info.misc().is_empty() {
        info.misc()
    } else {
        format!("{}:{:?}", info.human_name(), info.index())
    }
}

fn select_camera<'a>(
    devices: &'a [CameraInfo],
    selected: &mut Option<String>,
) -> Result<&'a CameraInfo, Failure> {
    let info = devices
        .iter()
        .find(|d| selected.as_ref().is_none_or(|key| camera_key(d) == *key))
        .ok_or_else(|| {
            if selected.is_some() {
                Failure::disconnected()
            } else {
                Failure {
                    cause: Cause::Missing,
                    detail: "Camera detection returned an empty device list.".into(),
                }
            }
        })?;
    selected.get_or_insert_with(|| camera_key(info));
    Ok(info)
}

fn open_camera(info: &CameraInfo, format: RequestedFormatType) -> Result<Camera, Failure> {
    let mut cam = Camera::new(
        info.index().clone(),
        RequestedFormat::new::<RgbAFormat>(format),
    )
    .map_err(|e| Failure::driver("Opening the camera", e))?;
    #[cfg(windows)]
    if cam.info().misc() != info.misc() {
        return Err(Failure::disconnected());
    }
    cam.open_stream()
        .map_err(|e| Failure::driver("Starting the video stream", e))?;
    Ok(cam)
}

fn capture(out: &Feed, selected: &mut Option<String>) -> Result<(), Failure> {
    let devices =
        nokhwa::query(ApiBackend::Auto).map_err(|e| Failure::driver("Detecting webcams", e))?;
    let info = select_camera(&devices, selected)?;
    out.camera.lock().unwrap().name = info.human_name().trim().to_owned();
    if out.stopped() {
        return Ok(());
    }
    let want = CameraFormat::new(Resolution::new(640, 480), FrameFormat::MJPEG, 30);
    let mut cam = match open_camera(info, RequestedFormatType::Closest(want)) {
        Ok(cam) => cam,
        Err(first) if matches!(first.cause, Cause::Format | Cause::Unknown) && !out.stopped() => {
            if first.cause == Cause::Format {
                out.camera.lock().unwrap().failure = Some(Failure {
                    cause: Cause::TryingFormat,
                    detail: first.detail.clone(),
                });
            }
            open_camera(info, RequestedFormatType::None).map_err(|mut fallback| {
                fallback.detail = format!(
                    "Preferred format — {}\nAutomatic format — {}",
                    first.detail, fallback.detail
                );
                fallback
            })?
        }
        Err(error) => return Err(error),
    };
    // Opening a stream resolves earlier initialization errors. Only a decoded
    // frame can transition the camera from starting to connected.
    out.camera.lock().unwrap().failure = None;
    let mut last = Instant::now() - Duration::from_secs(1);
    while !out.stopped() {
        let frame = cam
            .frame()
            .map_err(|e| Failure::driver("Reading a frame", e))?;
        if last.elapsed() >= out.interval() {
            last = Instant::now();
            let img = frame
                .decode_image::<RgbAFormat>()
                .map_err(|e| Failure::driver("Decoding a frame", e))?;
            out.camera_frame(img.dimensions(), img.into_raw());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn authorize() -> Result<(), Failure> {
    let (tx, rx) = std::sync::mpsc::channel();
    nokhwa::nokhwa_initialize(move |granted| {
        let _ = tx.send(granted);
    });
    match rx.recv_timeout(Duration::from_secs(90)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Failure {
            cause: Cause::Denied,
            detail: "macOS denied camera access.".into(),
        }),
        Err(e) => Err(Failure {
            cause: Cause::Unknown,
            detail: format!("Checking camera permission — {e}"),
        }),
    }
}

pub fn webcam() -> Feed {
    Feed::run(|out| {
        let mut selected = None;
        let mut last_error = String::new();
        while !out.stopped() {
            let manual = out.retry.swap(false, Ordering::AcqRel);
            {
                let mut monitor = out.camera.lock().unwrap();
                monitor.attempt = Instant::now();
                if manual {
                    monitor.failure = None;
                }
            }
            let attempt = || {
                #[cfg(target_os = "macos")]
                authorize()?;
                capture(&out, &mut selected)
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(attempt))
                .unwrap_or_else(|_| {
                    Err(Failure {
                        cause: Cause::Unknown,
                        detail: "Camera driver interrupted capture.".into(),
                    })
                });
            if let Err(mut error) = result {
                if selected.is_some() && error.cause == Cause::Missing {
                    error.cause = Cause::Disconnected;
                }
                if error.detail != last_error {
                    crate::diagnostic(&format!("Webcam: {}", error.detail));
                    last_error.clone_from(&error.detail);
                }
                out.camera_offline(error);
                // The capture thread owns the camera. A manual retry only shortens
                // the delay, so a blocked driver cannot spawn competing streams.
                for _ in 0..20 {
                    if out.stopped() || out.retry_pending() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_startup_waits_five_seconds_for_a_frame() {
        let mut monitor = Monitor::default();
        let start = monitor.attempt;
        let almost_ready = start + Duration::from_millis(4999);
        assert!(matches!(monitor.status(start), Status::Starting));
        assert!(matches!(monitor.status(almost_ready), Status::Starting));
        assert!(matches!(
            monitor.status(start + Duration::from_secs(5)),
            Status::Issue(Failure {
                cause: Cause::Stalled,
                ..
            })
        ));
        monitor.name = "BRIO 4K Stream Edition".into();
        monitor.last_frame = Some(almost_ready);
        assert!(
            matches!(monitor.status(almost_ready), Status::Connected(name) if name == "BRIO 4K Stream Edition")
        );
    }

    #[test]
    fn same_camera_returns_at_another_index() {
        let device =
            |id: &str, index| CameraInfo::new("USB camera", "", id, CameraIndex::Index(index));
        let mut selected = None;
        assert_eq!(
            select_camera(&[], &mut selected).unwrap_err().cause,
            Cause::Missing
        );
        let initial = [device("first", 1040), device("other", 1041)];
        select_camera(&initial, &mut selected).unwrap();
        let unplugged = [device("other", 1040)];
        for devices in [&unplugged[..], &[]] {
            assert_eq!(
                select_camera(devices, &mut selected).unwrap_err().cause,
                Cause::Disconnected
            );
        }
        let reconnected = [device("other", 1040), device("first", 1041)];
        assert_eq!(
            select_camera(&reconnected, &mut selected).unwrap().misc(),
            "first"
        );
    }

    #[test]
    fn driver_reports_only_supported_diagnoses() {
        for (reason, cause) in [
            ("Erişim engellendi (0x80070005)", Cause::Denied),
            ("Permission denied (os error 13)", Cause::Denied),
            ("Device or resource busy (os error 16)", Cause::Busy),
            ("Error (0x800700AA)", Cause::Busy),
            ("Error (0x80070020)", Cause::Busy),
            ("No device", Cause::Missing),
            ("Error (0xC00D3EA2)", Cause::Disconnected),
            ("Failed to fulfill requested format", Cause::Format),
            ("Error (0xC00D36B4)", Cause::Format),
            ("Error (0xC00D3704)", Cause::Unknown),
            ("Error (0x800700050)", Cause::Unknown),
            ("Failed to initialize", Cause::Unknown),
        ] {
            let error = Failure::driver(
                "Opening",
                NokhwaError::OpenDeviceError("Busy camera".into(), reason.into()),
            );
            assert_eq!(error.cause, cause, "{reason}");
            assert!(error.detail.contains(reason));
        }
    }

    #[test]
    fn stale_webcam_clears_and_restores_overlay() {
        let feed = Feed::default();
        feed.camera_frame((1, 1), vec![10; 4]);
        feed.camera.lock().unwrap().last_frame = Some(Instant::now() - Duration::from_secs(3));
        assert!(feed.latest().is_none());
        assert!(matches!(
            feed.camera_status(),
            Status::Issue(Failure {
                cause: Cause::Stalled,
                ..
            })
        ));
        feed.camera_frame((1, 1), vec![20; 4]);
        assert!(matches!(feed.camera_status(), Status::Connected(_)));
        assert_eq!(feed.latest().unwrap().data, [20; 4]);
    }

    #[test]
    fn retry_and_recovery_clear_the_failure() {
        let feed = Feed::default();
        feed.camera_offline(Failure::driver(
            "Opening",
            NokhwaError::OpenStreamError("Permission denied".into()),
        ));
        assert!(matches!(
            feed.camera_status(),
            Status::Issue(Failure {
                cause: Cause::Denied,
                ..
            })
        ));
        feed.retry_camera();
        assert!(feed.retry_pending());
        feed.camera_frame((1, 1), vec![10; 4]);
        assert!(!feed.retry_pending());
        assert!(matches!(feed.camera_status(), Status::Connected(_)));
        feed.camera_offline(Failure::driver(
            "Reading",
            NokhwaError::ReadFrameError("Capture failed".into()),
        ));
        assert!(feed.latest().is_none());
        assert!(matches!(
            feed.camera_status(),
            Status::Issue(Failure {
                cause: Cause::Interrupted,
                ..
            })
        ));
    }
}
