# Changelog

## Unreleased

### Added

- **Audio only** records computer sound, the microphone or both together without screen or webcam capture. Choose M4A, MP3 or uncompressed WAV before starting. The recorder remembers the last format.

## 0.2.1 — 2026-12-21

### Changed

- The installed recorder opens immediately and checks the local project once after launch. Click **Update & restart** beside the version at the bottom to switch builds.
- Updates wait for recording, saving and export to finish. If a warning or error needs attention, the result stays visible until you choose to restart.
- New Windows installations use the per-user Programs folder so Start menu shortcuts can find the app outside the terminal that installed it.

## 0.2.0 — 2026-12-15

### Added

- Automatic echo cancellation reduces repeated computer sound in recordings when speakers play into the microphone. Enable **Computer** and **Microphone** together to use it.

## 0.1.2 — 2026-12-14

### Fixed

- Normal webcam startup now shows **Starting webcam…** for up to five seconds. The first frame replaces it with the connected camera’s name.
- Camera warnings distinguish missing, disconnected, busy, blocked, unsupported and unresponsive cameras when the driver provides enough information. **View details** shows the diagnostic message and any error code.

### Added

- Preview the webcam before choosing a screen or window. Retry a failed connection or open camera privacy settings after an access denial without stopping screen recording.

## 0.1.1 — 2026-12-14

### Fixed

- Brief audio buffer interruptions no longer block Start or stop a recording. Computer audio follows the default output, and the recorder retries the original microphone and fills audio gaps with silence.
- A disconnected webcam drops out of the picture while the screen keeps recording. The overlay returns in its saved position when the camera reconnects.
- Recordings now use independently playable segments. A stalled or failed video encoder triggers a software retry, with partial recovery if encoding cannot continue.
- If damaged audio prevents finalization, the recorder saves a video-only MP4 and keeps the original files for recovery. The results screen identifies partial recordings.
- Recovery warnings appear during capture and remain in the recording summary even if a share export fails. Technical details stay in a local diagnostic log.
