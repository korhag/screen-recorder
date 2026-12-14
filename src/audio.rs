use anyhow::{bail, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, Sample, SampleFormat,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Instant,
};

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
}
#[derive(Clone)]
pub struct Track {
    buf: Arc<Mutex<Buffer>>,
    epoch: Instant,
}
pub struct Input {
    pub track: Track,
    _stream: cpal::Stream,
}
impl Track {
    fn time(&self, now: Instant) -> i64 {
        (now.duration_since(self.epoch).as_secs_f64() * RATE as f64).round() as i64
    }
    fn receive<T: Sample>(&self, data: &[T], ch: usize, rate: u32)
    where
        f32: FromSample<T>,
    {
        let now = self.time(Instant::now());
        let mut b = self.buf.lock().unwrap();
        let step = rate as f64 / RATE as f64;
        let frames = data.len() / ch;
        let stamp = now - (frames as f64 / step).round() as i64;
        let end = b.start + b.samples.len() as i64;
        // Use the sample clock for adjacent buffers. Re-anchor after silence or clock drift.
        if b.samples.is_empty() || (stamp - end).abs() > RATE as i64 / 40 {
            if stamp > end && stamp - end < RATE as i64 * 2 {
                b.samples
                    .extend(std::iter::repeat_n([0.; 2], (stamp - end) as usize));
            } else if stamp < end && end - stamp < b.samples.len() as i64 {
                let len = (stamp - b.start) as usize;
                b.samples.truncate(len);
            } else {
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
    pub fn meter(&self) -> f32 {
        let mut buf = self.buf.lock().unwrap();
        let v = buf.peak;
        buf.peak *= 0.78;
        v
    }
    pub fn error(&self) -> Option<String> {
        self.buf.lock().unwrap().error.clone()
    }
    fn mix(&self, since: Instant, offset: usize, out: &mut [Stereo], gain: f32) {
        let b = self.buf.lock().unwrap();
        let index = self.time(since) + offset as i64 - b.start;
        for (i, p) in out.iter_mut().enumerate() {
            if let Some(s) = b.samples.get((index + i as i64) as usize) {
                p[0] += s[0] * gain;
                p[1] += s[1] * gain;
            }
        }
    }
}
pub fn listen(system: bool) -> Result<Input> {
    #[cfg(target_os = "linux")]
    let host = cpal::host_from_id(cpal::HostId::PipeWire)?;
    #[cfg(not(target_os = "linux"))]
    let host = cpal::default_host();
    let (device, cfg) = if system {
        let d = host
            .default_output_device()
            .context("No audio output device")?;
        let cfg = d.default_output_config()?;
        (d, cfg)
    } else {
        let d = host.default_input_device().context("No microphone found")?;
        let cfg = d.default_input_config()?;
        (d, cfg)
    };
    let track = Track {
        buf: Default::default(),
        epoch: Instant::now(),
    };
    let tx = track.clone();
    let errors = track.clone();
    let onerror = move |e: cpal::Error| errors.buf.lock().unwrap().error = Some(e.to_string());
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate();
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
    stream.play()?;
    Ok(Input {
        track,
        _stream: stream,
    })
}
#[derive(Default)]
pub struct Mixer {
    pub tracks: Vec<(Track, f32)>,
    attenuation: f32,
}
impl Mixer {
    #[cfg(test)]
    pub fn tone() -> Self {
        let track = Track {
            buf: Default::default(),
            epoch: Instant::now(),
        };
        track.buf.lock().unwrap().samples = (0..RATE * 4)
            .map(|n| [(n as f32 * 0.063).sin() * 0.2; 2])
            .collect();
        Self {
            tracks: vec![(track, 1.)],
            attenuation: 1.,
        }
    }
    pub fn pcm(&mut self, since: Instant, offset: usize, count: usize) -> Vec<u8> {
        let mut buf = vec![[0.; 2]; count];
        for (track, gain) in &self.tracks {
            track.mix(since, offset, &mut buf, *gain)
        }
        self.limit(&buf)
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
