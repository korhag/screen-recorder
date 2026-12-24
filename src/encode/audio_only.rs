use super::{audio_note, audio_pipe, command, reserve, run, Saved};
use crate::audio::{Mixer, RATE};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioFormat {
    #[default]
    M4a,
    Mp3,
    Wav,
}

impl AudioFormat {
    pub const ALL: [Self; 3] = [Self::M4a, Self::Mp3, Self::Wav];

    pub fn label(self) -> &'static str {
        match self {
            Self::M4a => "M4A",
            Self::Mp3 => "MP3",
            Self::Wav => "WAV",
        }
    }
}

pub struct AudioJob {
    pub mixer: Mixer,
    pub stop: Arc<AtomicBool>,
    pub dir: PathBuf,
    pub format: AudioFormat,
}

impl AudioJob {
    pub fn record(
        mut self,
        started: impl FnOnce(Instant),
        finishing: impl FnOnce(),
    ) -> Result<Saved> {
        ensure!(self.mixer.tracks().len() > 0, "No audio source selected");
        let ext = self.format.label().to_ascii_lowercase();
        let (path, tmp) = reserve(&self.dir, &ext)?;
        let output = tmp.join(format!("sound.{ext}"));
        let stream = if self.format == AudioFormat::M4a {
            tmp.join("sound.aac")
        } else {
            output.clone()
        };

        self.capture(&stream, started, finishing)
            .and_then(|()| {
                if self.format == AudioFormat::M4a {
                    // Wrap AAC packets without another lossy encode.
                    run(command()
                        .args(["-f", "aac", "-i"])
                        .arg(&stream)
                        .args(["-c:a", "copy", "-bsf:a", "aac_adtstoasc"])
                        .arg(&output))?;
                }
                publish(&output, &path)
            })
            .with_context(|| {
                let format = self.format.label();
                if fs::remove_dir(&tmp).is_ok() {
                    format!("Could not record {format}. Check FFmpeg and free disk space.")
                } else {
                    format!(
                        "Could not save {format}. Recovery files are in {}",
                        tmp.display()
                    )
                }
            })?;

        if self.format == AudioFormat::M4a {
            let _ = fs::remove_file(stream);
        }
        let _ = fs::remove_dir(tmp);
        Ok(Saved {
            path,
            video_frames: None,
            note: audio_note(&self.mixer),
            partial: false,
        })
    }

    fn capture(
        &mut self,
        stream: &Path,
        started: impl FnOnce(Instant),
        finishing: impl FnOnce(),
    ) -> Result<()> {
        let mut writer = audio_pipe(stream, self.format)?;
        for track in self.mixer.tracks() {
            track.reset_stats();
        }
        let start = Instant::now();
        started(start);

        // Read slightly behind the clock so both devices have time to deliver
        // their callbacks. Bound each write even after a scheduler delay.
        const LAG: Duration = Duration::from_millis(100);
        const TICK: Duration = Duration::from_millis(20);
        let mut offset = 0;
        let mut write_until = |elapsed: Duration| -> Result<()> {
            let end = (elapsed.as_secs_f64() * RATE as f64) as usize;
            while offset < end {
                let count = (end - offset).min(RATE / 50);
                writer.send(&self.mixer.pcm(start, offset, count))?;
                offset += count;
            }
            Ok(())
        };
        while !self.stop.load(Ordering::Acquire) {
            write_until(start.elapsed().saturating_sub(LAG))?;
            thread::sleep(TICK);
        }
        // Freeze the endpoint before waiting for the final device callbacks.
        let end = start.elapsed().max(TICK);
        thread::sleep(LAG);
        write_until(end)?;
        finishing();
        writer.send(&self.mixer.finish())?;
        writer.close()
    }
}

fn publish(output: &Path, path: &Path) -> Result<()> {
    // Check the first decoded packet without re-reading an entire long recording.
    run(command()
        .args(["-xerror", "-abort_on", "empty_output", "-i"])
        .arg(output)
        .args(["-map", "0:a:0", "-frames:a", "1", "-f", "null", "-"]))
    .context("Cannot play the audio file")?;
    // Somebody may have saved a file with the same name since we started.
    fs::File::create_new(path).with_context(|| format!("Cannot create {}", path.display()))?;
    if let Err(error) = fs::rename(output, path) {
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Track;

    fn job(format: AudioFormat, mixer: Mixer) -> AudioJob {
        AudioJob {
            mixer,
            stop: Default::default(),
            dir: PathBuf::from("target/test-recordings/audio"),
            format,
        }
    }

    fn decode(path: &Path, format: AudioFormat) -> Result<Vec<i16>> {
        let decoded = command()
            .args(["-loglevel", "info", "-xerror", "-i"])
            .arg(path)
            .args(["-map", "0:a:0", "-f", "s16le", "-"])
            .output()?;
        let log = String::from_utf8_lossy(&decoded.stderr);
        assert!(decoded.status.success(), "{log}");
        let input = log.split("Stream mapping:").next().unwrap();
        let codec = match format {
            AudioFormat::M4a => "aac",
            AudioFormat::Mp3 => "mp3",
            AudioFormat::Wav => "pcm_s16le",
        };
        assert!(input.contains(&format!("Audio: {codec}")), "{log}");
        assert!(input.contains("48000 Hz, stereo"), "{log}");
        assert_eq!(input.matches("Audio:").count(), 1);
        assert!(!input.contains("Video:"), "{log}");
        Ok(decoded
            .stdout
            .as_chunks::<4>()
            .0
            .iter()
            .map(|frame| i16::from_le_bytes([frame[0], frame[1]]))
            .collect())
    }

    #[test]
    fn no_audio_source_cannot_start() {
        let result = job(AudioFormat::Wav, Mixer::default()).record(|_| panic!(), || panic!());
        assert!(result.is_err());
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn each_format_contains_only_the_selected_sources() -> Result<()> {
        for format in AudioFormat::ALL {
            for (computer, mic) in [(true, false), (false, true), (true, true)] {
                let output = Track::new();
                let input = Track::new();
                let mixer = Mixer::new(
                    computer.then(|| (output.clone(), 1.)),
                    mic.then(|| (input.clone(), 1.)),
                );
                let job = job(format, mixer);
                let stop = job.stop.clone();
                let (mut began, mut ended) = (Instant::now(), Instant::now());
                let saved = job.record(
                    |start| {
                        began = start;
                        // Mark different time ranges for each input. Feed both even
                        // when one is disabled so an unwanted source is detectable.
                        for (track, ms) in [(&output, 40), (&input, 220)] {
                            let mut samples = vec![0f32; RATE / 2];
                            for v in samples[ms * 48..(ms + 75) * 48].iter_mut().step_by(11) {
                                *v = 0.5;
                            }
                            track.receive_at(
                                &samples,
                                1,
                                RATE as u32,
                                start + Duration::from_millis(500),
                            );
                        }
                        thread::spawn(move || {
                            thread::sleep(Duration::from_millis(360));
                            stop.store(true, Ordering::Release);
                        });
                    },
                    || ended = Instant::now(),
                )?;
                assert_eq!(saved.video_frames, None);
                assert!(!saved.partial && saved.note.is_none());
                assert_eq!(
                    saved.path.extension().unwrap(),
                    format.label().to_ascii_lowercase().as_str()
                );
                let samples = decode(&saved.path, format)?;
                let seconds = samples.len() as f64 / RATE as f64;
                // Allow encoder padding and the 100 ms input callback delay.
                assert!(
                    seconds >= 0.35 && (seconds + 0.1 - (ended - began).as_secs_f64()).abs() < 0.08,
                    "{format:?}: {seconds}s"
                );
                let present = |lo: usize, hi: usize| {
                    samples[lo * 48..hi * 48]
                        .iter()
                        .any(|v| v.unsigned_abs() > 800)
                };
                assert_eq!(present(25, 160), computer, "computer in {format:?}");
                assert_eq!(present(205, 340), mic, "microphone in {format:?}");
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn immediate_stop_saves_quiet_audio_and_reports_device_loss() -> Result<()> {
        for format in AudioFormat::ALL {
            let track = Track::new();
            let job = job(format, Mixer::new(None, Some((track.clone(), 1.))));
            job.stop.store(true, Ordering::Release);
            let saved = job.record(
                |_| track.stream_error(cpal::ErrorKind::DeviceNotAvailable.into()),
                || {},
            )?;
            assert!(saved.note.unwrap().contains("unavailable"));
            let samples = decode(&saved.path, format)?;
            assert!(!samples.is_empty() && samples.iter().all(|&s| s == 0));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires FFmpeg"]
    fn failed_save_preserves_existing_file_and_recoverable_audio() -> Result<()> {
        let mut job = job(AudioFormat::Mp3, Mixer::new(Some((Track::new(), 1.)), None));
        // Isolate this job so the finishing callback can race its destination
        // without touching any other test's recordings.
        let (_, dir) = reserve(&job.dir, "mp3")?;
        job.dir = dir.clone();
        job.stop.store(true, Ordering::Release);
        let mut existing = PathBuf::new();
        let mut recovery = PathBuf::new();
        let result = job.record(
            |_| {},
            || {
                let tmp = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
                let stem = tmp
                    .file_stem()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .trim_start_matches('.');
                existing = dir.join(format!("{stem}.mp3"));
                recovery = tmp.join("sound.mp3");
                fs::write(&existing, b"existing recording").unwrap();
            },
        );
        let error = result.err().context("Expected a filename collision")?;
        assert!(error.to_string().contains("Recovery files"));
        assert_eq!(fs::read(existing)?, b"existing recording");
        assert!(!decode(&recovery, AudioFormat::Mp3)?.is_empty());
        Ok(())
    }
}
