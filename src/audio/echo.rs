use super::{Stereo, RATE};
use sonora::{
    config::{EchoCanceller, MaxProcessingRate, Pipeline, TransparentModeType},
    AudioProcessing, Config, StreamConfig,
};
use std::collections::VecDeque;

const BLOCK: usize = RATE / 100;
// Loopback callbacks can arrive later than mic callbacks. Give the reference
// a 20 ms lead inside AEC3. Compensate for it along with the measured 430
// sample impulse delay of the 48 kHz filter, leaving both tracks in sync.
const REFERENCE_LEAD: usize = 2 * BLOCK;
const LATENCY: usize = 430 + REFERENCE_LEAD;

fn processor() -> AudioProcessing {
    let stream = StreamConfig::new(RATE as u32, 2);
    let mut tuning = sonora::config::EchoCanceller3Config::default();
    // Assume weak speaker pickup until the adaptive filter learns the room.
    // The unity default can suppress narration over unrelated loud playback.
    tuning.ep_strength.default_gain = 0.04;
    // Allow the first consonant after sustained playback to open the
    // suppressor quickly, even if the preceding echo was fully suppressed.
    tuning.suppressor.floor_first_increase = 0.1;
    // AEC3's internal delay line runs at the 16 kHz split-band rate.
    tuning.delay.fixed_capture_delay_samples = REFERENCE_LEAD * 16000 / RATE;
    AudioProcessing::builder()
        .config(Config {
            pipeline: Pipeline {
                maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
                multi_channel_render: true,
                multi_channel_capture: true,
                ..Default::default()
            },
            echo_canceller: Some(EchoCanceller {
                transparent_mode: TransparentModeType::Hmm,
                enforce_high_pass_filtering: false,
            }),
            ..Default::default()
        })
        .render_config(stream)
        .capture_config(stream)
        .echo_canceller3_config(tuning)
        .build()
}

struct Frame {
    computer: Stereo,
    mic: Stereo,
    filter: bool,
}

pub(super) struct Filter {
    engine: Option<AudioProcessing>,
    generation: Option<[u64; 2]>,
    gains: [f32; 2],
    pending: VecDeque<Frame>,
    // Input already processed but still inside the filter's delay.
    buffered: usize,
    echo_tail: usize,
}

impl Filter {
    pub fn new(computer: f32, mic: f32) -> Self {
        Self {
            engine: Some(processor()),
            generation: None,
            gains: [computer, mic],
            pending: VecDeque::new(),
            buffered: 0,
            echo_tail: 0,
        }
    }

    pub fn push(
        &mut self,
        computer: &[Stereo],
        mic: &[Stereo],
        generation: [u64; 2],
    ) -> Vec<Stereo> {
        let mut out = Vec::with_capacity(computer.len() + BLOCK);
        if self
            .generation
            .replace(generation)
            .is_some_and(|old| old != generation)
        {
            self.drain(&mut out, true);
            if self.engine.is_some() {
                self.engine = Some(processor());
            }
            self.echo_tail = 0;
            self.buffered = 0;
        }
        for (&computer, &mic) in computer.iter().zip(mic) {
            // Keep feeding silence so delayed reflections can decay. Beyond
            // that window pass narration through unchanged. Never fill a mic gap.
            if computer != [0.; 2] {
                self.echo_tail = RATE / 2;
            }
            self.pending.push_back(Frame {
                computer,
                mic,
                filter: self.echo_tail > 0 && mic != [0.; 2],
            });
            self.echo_tail = self.echo_tail.saturating_sub(1);
        }
        self.drain(&mut out, false);
        out
    }

    pub fn finish(&mut self) -> Vec<Stereo> {
        let mut out = Vec::with_capacity(self.pending.len());
        self.drain(&mut out, true);
        out
    }

    // 30 fps gives us 1,600 frames per write. AEC3 needs consecutive 480-frame
    // blocks. Keep the unconsumed input and the original audio until its matching
    // filtered output arrives. Only zero-pad on discontinuities and at stop.
    fn drain(&mut self, out: &mut Vec<Stereo>, flush: bool) {
        while !self.pending.is_empty()
            && (flush || self.engine.is_none() || self.pending.len() >= self.buffered + BLOCK)
        {
            let mut clean = [[0.; BLOCK]; 2];
            if let Some(engine) = &mut self.engine {
                let input = self.pending.iter().skip(self.buffered).take(BLOCK);
                if let Err(error) = process(engine, input, &mut clean) {
                    crate::diagnostic(&format!("Echo cancellation disabled: {error}"));
                    self.engine = None;
                }
            }
            let skip = (LATENCY - self.buffered).min(BLOCK);
            let count = if self.engine.is_some() {
                (BLOCK - skip).min(self.pending.len())
            } else {
                self.pending.len()
            };
            for (i, frame) in self.pending.drain(..count).enumerate() {
                let mic = if self.engine.is_some() && frame.filter {
                    [clean[0][skip + i], clean[1][skip + i]]
                } else {
                    frame.mic
                };
                out.push(std::array::from_fn(|ch| {
                    frame.computer[ch] * self.gains[0] + mic[ch] * self.gains[1]
                }));
            }
            self.buffered = (self.buffered + BLOCK).min(LATENCY);
        }
    }
}

fn process<'a>(
    engine: &mut AudioProcessing,
    input: impl Iterator<Item = &'a Frame>,
    [left, right]: &mut [[f32; BLOCK]; 2],
) -> anyhow::Result<()> {
    let mut render = [[0.; BLOCK]; 2];
    let mut capture = [[0.; BLOCK]; 2];
    for (i, frame) in input.enumerate() {
        for ch in 0..2 {
            render[ch][i] = frame.computer[ch].clamp(-1., 1.);
            capture[ch][i] = frame.mic[ch].clamp(-1., 1.);
        }
    }
    engine.process_render_f32(&[&render[0], &render[1]], &mut [left, right])?;
    // Both inputs were read for the same interval on the recorder timeline.
    engine.set_stream_delay_ms(0)?;
    engine.process_capture_f32(&[&capture[0], &capture[1]], &mut [left, right])?;
    anyhow::ensure!(
        left.iter().chain(right.iter()).all(|v| v.is_finite()),
        "invalid AEC output"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_flushes_old_audio_and_drops_the_old_echo_path() {
        let mut filter = Filter::new(1., 0.5);
        let computer = [[0.3, -0.4]; 1600];
        let mic = [[0.18, 0.2]; 1600];
        let silence = [[0.; 2]; 1600];
        let mut mixed = filter.push(&computer, &silence, [1, 1]);
        mixed.extend(filter.push(&silence, &mic, [2, 1]));
        mixed.extend(filter.push(&silence, &mic, [2, 2]));
        mixed.extend(filter.finish());
        assert_eq!(mixed.len(), 4800);
        assert_eq!(mixed[..1600], computer);
        assert!(mixed[1600..].iter().all(|s| *s == [0.09, 0.1]));
    }

    #[test]
    fn filter_failure_keeps_pending_audio() {
        let mut filter = Filter::new(0.5, 2.);
        let mut mixed = filter.push(&[[0.5; 2]; 300], &[[0.1; 2]; 300], [1, 1]);
        assert!(mixed.is_empty());
        filter.engine = None;
        mixed.extend(filter.push(&[[0.25; 2]; 300], &[[0.2; 2]; 300], [1, 1]));
        mixed.extend(filter.finish());
        assert_eq!(mixed[..300], [[0.45; 2]; 300]);
        assert_eq!(mixed[300..], [[0.525; 2]; 300]);
    }

    #[test]
    fn reduces_speaker_echo_and_preserves_narration() {
        use std::f32::consts::TAU;
        // Independent stereo playback, with a quieter delayed copy and
        // reflection at the mic. Add voiced bursts over the last two seconds.
        let mut seed = 17u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as i32 as f32 / i32::MAX as f32) * 0.3
        };
        let computer: Vec<_> = (0..RATE * 6).map(|_| [noise(), noise()]).collect();
        for delay_ms in [
            None,
            Some(-10),
            Some(1),
            Some(8),
            Some(40),
            Some(85),
            Some(150),
        ] {
            let mut filter = Filter::new(0.6, 1.2);
            let mut echo_energy = 0.;
            let mut residual = 0.;
            let mut voice_energy = 0.;
            let mut voice_projection = 0.;
            let mut out_energy = 0.;
            let mut written = 0;
            let voice = |i: usize| {
                let t = i as f32 / RATE as f32;
                if t < 4. {
                    return 0.;
                }
                let phase = TAU * (220. * t + 4. * (TAU * t).sin());
                (0.18 * phase.sin() + 0.11 * (3. * phase).sin() + 0.08 * (5. * phase).sin())
                    * (TAU * 2. * t).sin().abs()
            };
            let echo = |i: usize| {
                let Some(delay) = delay_ms else {
                    return 0.;
                }; // headphones
                let j = (i as isize - delay * RATE as isize / 1000) as usize;
                if j >= computer.len() {
                    return 0.;
                }
                0.29 * computer[j][0]
                    + 0.13 * computer[j][1]
                    + if j >= 349 {
                        0.08 * computer[j - 349][0]
                    } else {
                        0.
                    }
            };
            for (n, block) in computer.chunks(1600).enumerate() {
                let mic: Vec<_> = (n * 1600..(n + 1) * 1600)
                    .map(|i| [voice(i) + echo(i); 2])
                    .collect();
                for sample in filter.push(block, &mic, [1, 1]) {
                    let i = written;
                    let cleaned = (sample[0] - 0.6 * computer[i][0]) / 1.2;
                    if (3 * RATE..4 * RATE).contains(&i) {
                        echo_energy += echo(i).powi(2);
                        residual += cleaned.powi(2);
                    } else if i >= 4 * RATE {
                        voice_energy += voice(i).powi(2);
                        voice_projection += voice(i) * cleaned;
                        out_energy += cleaned.powi(2);
                    }
                    written += 1;
                }
            }
            assert_eq!(written + filter.finish().len(), computer.len());
            assert!(filter.engine.is_some());
            let gain = voice_projection / voice_energy;
            let correlation = voice_projection / (out_energy * voice_energy).sqrt();
            println!(
                "Delay {delay_ms:?} ms, narration gain {gain:.3}, correlation {correlation:.3}"
            );
            if delay_ms.is_some() {
                let reduction = 10. * (echo_energy / residual).log10();
                println!("Echo reduction {reduction:.1} dB");
                assert!(reduction >= 10.);
            }
            assert!((0.65..1.25).contains(&gain) && correlation > 0.8);
        }
    }

    #[test]
    fn impulse_latency() {
        let mut engine = processor();
        let mut samples = Vec::new();
        for n in 0..20 {
            let frames = (0..BLOCK)
                .map(|i| Frame {
                    computer: [0.; 2],
                    mic: [if i == 100 && n == 12 { 0.5 } else { 0. }; 2],
                    filter: true,
                })
                .collect::<Vec<_>>();
            let mut dest = [[0.; BLOCK]; 2];
            process(&mut engine, frames.iter(), &mut dest).unwrap();
            samples.extend(dest[0]);
        }
        let peak = samples
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        assert_eq!(peak - (12 * BLOCK + 100), LATENCY);
    }
}
