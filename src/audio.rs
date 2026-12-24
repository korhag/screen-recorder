use anyhow::{bail, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, Sample, SampleFormat,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

mod echo;

pub const RATE: usize = 48000;
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Level {
    pub enabled: bool,
    pub percent: u16,
}
impl Level {
    pub fn gain(self) -> f32 {
        if self.enabled {
            self.percent.min(500) as f32 / 100.
        } else {
            0.
        }
    }
}

type Stereo = [f32; 2];
#[derive(Default)]
struct Buffer {
    start: i64,
    samples: VecDeque<Stereo>,
    fraction: f64,
    peak: f32,
    error: Option<String>,
    interrupted: bool,
    xruns: u64,
    resync: bool,
    generation: u64,
    last: Option<Instant>,
}
#[derive(Clone)]
pub struct Track {
    buf: Arc<Mutex<Buffer>>,
    epoch: Instant,
}
pub struct Input {
    pub track: Track,
    _keep_alive: mpsc::Sender<()>,
}
#[cfg(test)]
impl Input {
    pub fn silent() -> Self {
        Self {
            track: Track::new(),
            _keep_alive: mpsc::channel().0,
        }
    }
}

// Output follows the system default. Microphone selection stays with a single
// concrete endpoint until the user disables it or clears the preview.
enum Route {
    Computer,
    Microphone(Option<cpal::DeviceId>),
}

impl Route {
    fn device<D>(
        &mut self,
        output: impl FnOnce() -> Option<D>,
        default_mic: impl FnOnce() -> Result<cpal::DeviceId>,
        by_id: impl FnOnce(&cpal::DeviceId) -> Option<D>,
    ) -> Result<D> {
        match self {
            Self::Computer => output().context("No audio output"),
            Self::Microphone(selected) => {
                let id = match selected {
                    Some(id) => id,
                    None => selected.insert(default_mic()?),
                };
                by_id(id).context("Waiting for the original microphone")
            }
        }
    }
}

impl Track {
    pub(crate) fn new() -> Self {
        Self {
            buf: Default::default(),
            epoch: Instant::now(),
        }
    }

    fn time(&self, now: Instant) -> i64 {
        (now.duration_since(self.epoch).as_secs_f64() * RATE as f64).round() as i64
    }
    fn receive<T: Sample>(&self, data: &[T], ch: usize, rate: u32)
    where
        f32: FromSample<T>,
    {
        self.receive_at(data, ch, rate, Instant::now());
    }
    pub(crate) fn receive_at<T: Sample>(&self, data: &[T], ch: usize, rate: u32, instant: Instant)
    where
        f32: FromSample<T>,
    {
        let now = self.time(instant);
        let mut b = self.buf.lock().unwrap();
        let step = rate as f64 / RATE as f64;
        let frames = data.len() / ch;
        let stamp = now - (frames as f64 / step).round() as i64;
        let end = b.start + b.samples.len() as i64;
        // Use the sample clock for adjacent buffers. Re-anchor after silence or clock drift.
        b.last = Some(instant);
        if std::mem::take(&mut b.resync)
            || b.samples.is_empty()
            || (stamp - end).abs() > RATE as i64 / 40
        {
            b.generation += 1;
            if stamp > end && stamp - end < RATE as i64 * 2 {
                b.samples
                    .extend(std::iter::repeat_n([0.; 2], (stamp - end) as usize));
            } else if stamp < end && end - stamp < b.samples.len() as i64 {
                let len = (stamp - b.start) as usize;
                b.samples.truncate(len);
            } else if stamp != end {
                b.samples.clear();
                b.start = stamp;
            }
        }
        while (b.fraction as usize) < frames {
            let i = b.fraction as usize;
            let t = (b.fraction - i as f64) as f32;
            let channel = |k: usize| {
                let a = data[i * ch + k].to_sample::<f32>();
                let z = data[(i + 1).min(frames - 1) * ch + k].to_sample::<f32>();
                a + (z - a) * t
            };
            let frame = [channel(0), channel(1.min(ch - 1))];
            b.peak = b.peak.max(frame[0].abs()).max(frame[1].abs());
            b.samples.push_back(frame);
            b.fraction += step;
        }
        b.fraction -= frames as f64;
        let excess = b.samples.len().saturating_sub(RATE * 3);
        b.samples.drain(..excess);
        b.start += excess as i64;
    }
    fn reconnecting(&self, message: String) {
        let mut b = self.buf.lock().unwrap();
        b.error = Some(message);
        b.interrupted = true;
        b.resync = true;
        b.peak = 0.;
    }
    fn prepare_stream(&self) {
        let mut b = self.buf.lock().unwrap();
        b.error = None;
        b.fraction = 0.;
        b.last = None;
    }
    pub(crate) fn stream_error(&self, e: cpal::Error) {
        let mut b = self.buf.lock().unwrap();
        if e.kind() == cpal::ErrorKind::Xrun {
            b.xruns += 1;
            b.resync = true;
        } else {
            b.error = Some(e.to_string());
            b.interrupted = true;
        }
    }
    pub fn interrupted(&self) -> (bool, u64) {
        let b = self.buf.lock().unwrap();
        (b.interrupted, b.xruns)
    }
    pub fn reset_stats(&self) {
        let mut b = self.buf.lock().unwrap();
        b.interrupted = b.error.is_some();
        b.xruns = 0;
    }
    pub fn meter(&self) -> f32 {
        let mut buf = self.buf.lock().unwrap();
        let v = buf.peak;
        buf.peak *= 0.78;
        v
    }
    pub fn error(&self) -> Option<String> {
        self.buf.lock().unwrap().error.clone()
    }
    fn mix(&self, since: Instant, offset: usize, out: &mut [Stereo], gain: f32) -> u64 {
        let b = self.buf.lock().unwrap();
        let index = self.time(since) + offset as i64 - b.start;
        for (i, p) in out.iter_mut().enumerate() {
            if let Some(s) = b.samples.get((index + i as i64) as usize) {
                p[0] += s[0] * gain;
                p[1] += s[1] * gain;
            }
        }
        b.generation
    }
}
pub fn listen(system: bool) -> Input {
    let track = Track::new();
    let (keep, cancel) = mpsc::channel();
    let worker = track.clone();
    thread::spawn(move || {
        let mut route = if system {
            Route::Computer
        } else {
            Route::Microphone(None)
        };
        let mut previous_error = String::new();
        while cancel.try_recv() != Err(mpsc::TryRecvError::Disconnected) {
            match monitor(&mut route, &worker, &cancel) {
                Ok(()) => break,
                Err(e) => {
                    let message = format!("{e:#}");
                    if previous_error != message {
                        crate::diagnostic(&format!(
                            "{}: {message}",
                            if system { "Computer" } else { "Microphone" }
                        ));
                        previous_error = message.clone();
                    }
                    worker.reconnecting(message);
                }
            }
            if cancel
                .recv_timeout(Duration::from_secs(1))
                .is_err_and(|e| e == mpsc::RecvTimeoutError::Disconnected)
            {
                break;
            }
        }
    });
    Input {
        track,
        _keep_alive: keep,
    }
}

fn monitor(route: &mut Route, track: &Track, cancel: &mpsc::Receiver<()>) -> Result<()> {
    #[cfg(target_os = "linux")]
    let host = cpal::host_from_id(cpal::HostId::PipeWire)?;
    #[cfg(not(target_os = "linux"))]
    let host = cpal::default_host();
    let device = route.device(
        || host.default_output_device(),
        || Ok(host.default_input_device().context("No microphone")?.id()?),
        |id| host.device_by_id(id),
    )?;
    let system = matches!(route, Route::Computer);
    let id = device.id()?;
    let cfg = if system {
        device.default_output_config()?
    } else {
        device.default_input_config()?
    };
    let tx = track.clone();
    let errors = track.clone();
    let onerror = move |e: cpal::Error| errors.stream_error(e);
    track.prepare_stream();
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate();
    if channels == 0 || rate == 0 {
        bail!("Audio device reported an invalid format");
    }
    macro_rules! connect {
        ($t:ty) => {
            device.build_input_stream(
                cfg.into(),
                move |samples: &[$t], _| tx.receive(samples, channels, rate),
                onerror,
                None,
            )?
        };
    }
    let stream = match cfg.sample_format() {
        SampleFormat::F32 => connect!(f32),
        SampleFormat::I16 => connect!(i16),
        SampleFormat::I32 => connect!(i32),
        SampleFormat::U16 => connect!(u16),
        SampleFormat::F64 => connect!(f64),
        other => bail!("Unsupported audio format {other:?}"),
    };
    if cancel.try_recv() == Err(mpsc::TryRecvError::Disconnected) {
        return Ok(());
    }
    stream.play()?;
    let started = Instant::now();
    loop {
        if cancel.recv_timeout(Duration::from_millis(500))
            == Err(mpsc::RecvTimeoutError::Disconnected)
        {
            return Ok(());
        }
        if let Some(e) = track.error() {
            bail!("{e}");
        }
        if system {
            // Loopback can legitimately be silent. Check the endpoint instead of peak level.
            if host
                .default_output_device()
                .and_then(|out| out.id().ok())
                .as_ref()
                != Some(&id)
            {
                bail!("Audio output changed")
            }
        } else if track.buf.lock().unwrap().last.unwrap_or(started).elapsed()
            > Duration::from_secs(3)
        {
            bail!("Microphone stopped delivering samples")
        }
    }
}
#[derive(Default)]
pub struct Mixer {
    tracks: Vec<(Track, f32)>,
    echo: Option<echo::Filter>,
    attenuation: f32,
}
impl Mixer {
    pub fn tracks(&self) -> impl ExactSizeIterator<Item = &Track> {
        self.tracks.iter().map(|(track, _)| track)
    }

    pub fn new(computer: Option<(Track, f32)>, microphone: Option<(Track, f32)>) -> Self {
        let echo = match (&computer, &microphone) {
            (Some((_, output)), Some((_, mic))) if *mic > 0. => {
                Some(echo::Filter::new(*output, *mic))
            }
            _ => None,
        };
        Self {
            tracks: computer.into_iter().chain(microphone).collect(),
            echo,
            attenuation: 1.,
        }
    }
    #[cfg(test)]
    pub fn tone() -> Self {
        let track = Track::new();
        track.buf.lock().unwrap().samples = (0..RATE * 4)
            .map(|n| [(n as f32 * 0.063).sin() * 0.2; 2])
            .collect();
        Self::new(Some((track, 1.)), None)
    }
    // Calls consume consecutive input ranges. With echo cancellation, incomplete
    // blocks are held until the next call or finish().
    pub fn pcm(&mut self, since: Instant, offset: usize, count: usize) -> Vec<u8> {
        let mut buf = vec![[0.; 2]; count];
        if let Some(filter) = &mut self.echo {
            let mut mic = vec![[0.; 2]; count];
            let output_id = self.tracks[0].0.mix(since, offset, &mut buf, 1.);
            let mic_id = self.tracks[1].0.mix(since, offset, &mut mic, 1.);
            let mixed = filter.push(&buf, &mic, [output_id, mic_id]);
            return self.limit(&mixed);
        }
        for (track, gain) in &self.tracks {
            track.mix(since, offset, &mut buf, *gain);
        }
        self.limit(&buf)
    }
    pub fn finish(&mut self) -> Vec<u8> {
        let Some(filter) = &mut self.echo else {
            return Vec::new();
        };
        let tail = filter.finish();
        self.limit(&tail)
    }
    fn limit(&mut self, buf: &[Stereo]) -> Vec<u8> {
        let mut pcm = Vec::with_capacity(buf.len() * 4);
        for s in buf {
            self.attenuation = (self.attenuation * 0.9998)
                .max(1.)
                .max(s[0].abs())
                .max(s[1].abs());
            for v in s {
                pcm.extend_from_slice(&((v / self.attenuation * 32767.) as i16).to_le_bytes())
            }
        }
        pcm
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_sources_and_muted_mic_bypass_echo_processing() {
        let epoch = Instant::now();
        let track = Track {
            epoch,
            buf: Default::default(),
        };
        track.receive_at(&[0.25f32; 480], 1, 48000, epoch + Duration::from_millis(10));
        let source = Some((track.clone(), 2.));
        for mut mixer in [
            Mixer::new(source.clone(), None),
            Mixer::new(None, source.clone()),
            Mixer::new(source, Some((track, 0.))),
        ] {
            assert!(mixer.echo.is_none());
            assert_eq!(mixer.pcm(epoch, 0, 480), 16383i16.to_le_bytes().repeat(960));
            assert!(mixer.finish().is_empty());
        }
    }

    #[test]
    fn dual_source_timeline_preserves_stereo_and_flushes_every_remainder() {
        let epoch = Instant::now();
        for frames in 1..=3 {
            let computer = Track {
                epoch,
                buf: Default::default(),
            };
            let mic = Track {
                epoch,
                buf: Default::default(),
            };
            let mut mixer = Mixer::new(Some((computer.clone(), 0.5)), Some((mic.clone(), 2.)));
            let mut pcm = Vec::new();
            let mut expected = Vec::new();
            for i in 0..frames {
                let mut raw = vec![0f32; 3200];
                raw[2] = 0.5;
                raw[3199] = -0.25;
                let end = epoch + Duration::from_secs_f64((i + 1) as f64 / 30.);
                computer.receive_at(&raw, 2, 48000, end);
                mic.receive_at(&[0f32; 1600], 1, 48000, end);
                expected.extend(
                    raw.iter()
                        .flat_map(|s| ((*s * 0.5 * 32767.) as i16).to_le_bytes()),
                );
                pcm.extend(mixer.pcm(epoch, i * 1600, 1600));
            }
            pcm.extend(mixer.finish());
            assert_eq!(pcm.len(), expected.len());
            assert_eq!(pcm, expected);
        }
    }

    #[test]
    fn headphones_reconnect_and_microphone_stays_pinned() {
        let mut computer = Route::Computer;
        for endpoint in [
            Some("headphones"),
            None,
            Some("speakers"),
            Some("headphones"),
        ] {
            let output = computer.device(|| endpoint, || unreachable!(), |_| unreachable!());
            assert_eq!(output.ok(), endpoint);
        }
        let mut microphone = Route::Microphone(None);
        let usb = cpal::DeviceId::new(cpal::default_host().id(), "usb");
        let first = microphone.device(|| None, || Ok(usb.clone()), |id| Some(id.clone()));
        assert_eq!(first.unwrap(), usb);
        let absent = microphone.device(|| None, || panic!("must not switch mics"), |_| None::<()>);
        assert!(absent.is_err());
        let restored = microphone.device(
            || None,
            || panic!("must not switch mics"),
            |id| Some(id.clone()),
        );
        assert_eq!(restored.unwrap(), usb);
    }
    #[test]
    fn two_sources_reconnect_on_the_same_timeline() {
        let epoch = Instant::now();
        let new_track = || Track {
            epoch,
            buf: Default::default(),
        };
        let (computer, microphone) = (new_track(), new_track());
        let mut mixer = Mixer {
            tracks: vec![(computer.clone(), 1.), (microphone.clone(), 1.)],
            ..Default::default()
        };
        let at = |ms| epoch + Duration::from_millis(ms);
        computer.receive_at(&[0.25f32; 480], 1, 48000, at(10));
        microphone.receive_at(&[0.5f32; 480], 1, 48000, at(10));
        computer.reconnecting("output changed".into());
        microphone.receive_at(&[0.5f32; 480], 1, 48000, at(20));
        microphone.reconnecting("mic unplugged".into());
        computer.prepare_stream();
        computer.receive_at(&[0.25f32; 441], 1, 44100, at(40));
        microphone.prepare_stream();
        microphone.receive_at(&[0.5f32; 480], 1, 48000, at(50));
        let samples = mixer.pcm(epoch, 0, 2400);
        for (i, expected) in [24575, 16383, 0, 8191, 16383].into_iter().enumerate() {
            let offset = (480 * i + 240) * 4;
            assert_eq!(
                i16::from_le_bytes([samples[offset], samples[offset + 1]]),
                expected
            );
        }
        assert!(computer.error().is_none() && microphone.error().is_none());
        assert!(computer.interrupted().0 && microphone.interrupted().0);
    }

    #[test]
    fn repeated_xruns_are_recoverable() {
        let track = Track {
            buf: Default::default(),
            epoch: Instant::now() - Duration::from_millis(100),
        };
        for _ in 0..5 {
            track.stream_error(cpal::ErrorKind::Xrun.into());
        }
        assert!(track.error().is_none());
        assert_eq!(track.interrupted(), (false, 5));
        track.receive(&[0.5f32; 480], 1, 48000);
        let mut out = vec![[0.; 2]; RATE / 5];
        track.mix(track.epoch, 0, &mut out, 1.);
        assert_eq!(out[0], [0., 0.]);
        assert_eq!(out.iter().filter(|x| x[0] > 0.).count(), 480);
        track.stream_error(cpal::ErrorKind::DeviceNotAvailable.into());
        track.stream_error(cpal::ErrorKind::Xrun.into());
        assert!(track.error().is_some());
        assert_eq!(track.interrupted(), (true, 6));
    }

    #[test]
    fn gains_and_peaks() {
        for (pct, want) in [(0, 0.), (100, 1.), (500, 5.)] {
            assert_eq!(
                Level {
                    enabled: true,
                    percent: pct
                }
                .gain(),
                want
            )
        }
        let mut m = Mixer::default();
        assert_eq!(m.limit(&[[5., -5.]]), [255, 127, 1, 128]);
    }
    #[test]
    fn mix_in_sync() {
        let t = Track {
            buf: Default::default(),
            epoch: Instant::now(),
        };
        t.receive(&[0.2f32; 441], 1, 44100);
        let mut b = t.buf.lock().unwrap();
        assert!(b.samples.len().abs_diff(480) <= 1);
        b.start = 0;
        drop(b);
        let mut m = Mixer {
            tracks: vec![(t.clone(), 1.), (t.clone(), 2.)],
            ..Default::default()
        };
        let bytes = m.pcm(t.epoch, 0, 2);
        assert_eq!(i16::from_le_bytes([bytes[0], bytes[1]]), 19660);
    }
}
