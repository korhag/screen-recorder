# Screen Recorder

## Install from a local project folder

Keep this folder in a permanent location. Only use a trusted checkout. Installing
or choosing to update builds and runs local code, including uncommitted edits.

- **Windows x64** — Double-click **Install.cmd**. Setup checks for Python 3.10+
  with Tk and pip, Rust and Visual Studio C++ Build Tools with a Windows SDK.
  It uses winget for missing tools. Accept any required system installer prompts.
  New installations use `%LOCALAPPDATA%\Programs\ScreenRecorder`. Existing
  installations in `%LOCALAPPDATA%\ScreenRecorder` keep their original location.
- **Linux x64** — Run **Install.sh** as your desktop user. If prompted, choose
  **Run in Terminal**. If the file opens as text, run `bash Install.sh` from
  the project folder. Debian and Ubuntu use sudo for missing system packages.
  Other distributions need the development libraries listed in Install.sh,
  Python 3.10+ with Tk and pip, curl, and the desktop capture services below.
  Setup installs Rust via rustup if Cargo is missing. The app lives under
  `~/.local/share/screen-recorder`. Some desktops require **Allow Launching**
  on the desktop shortcut or only show the application menu entry.

The first build needs internet access and can take several minutes. Setup opens
the app and creates **Screen Recorder** shortcuts on the desktop and in the
Start or applications menu. Close the recorder before rerunning setup to repair
the installation or connect it to a moved project.

On Windows, pin **Screen Recorder** from the Start menu or the running installed
app. If you pinned an older build with a generic icon, unpin it once, run
**Install.cmd** to refresh the shortcuts, then pin **Screen Recorder** again.
The new pin uses the same updater across builds.

### Updates

Open **Screen Recorder** from Start or the desktop. The installed copy opens
immediately. The launcher checks the local project once after the window opens.
It detects changes even when the version number stays the same. It never pulls
from GitHub. To check again, click the version at the bottom of the window
and choose **Check for updates**.

When changes are available, a small **Update & restart** tag appears beside the
version. Click it once to build, verify and reopen the new copy. Keep using the
same shortcut. Your recordings and preferences stay in place. Reselect the
capture source and camera after restarting.

The tag stays hidden during countdown, recording, saving and export. If you
start recording during an update, the restart waits for the video and any share
clips. If a recording ends with a warning or error, review the result and click
**Restart now** when you’re ready.

If the project is unavailable or the build fails, keep using the installed copy.
Click the version for details. Build output is in `update.log` inside the
installation folder. The launcher keeps the previous build for recovery if
the new one fails to open.

To remove the installed app and shortcuts, close the recorder and run
**Uninstall.cmd** or **Uninstall.sh** from the project folder. Recordings,
preferences, project files, Cargo build cache and system tools are kept.
Portable ZIP builds remain independent of this launcher.

## Record in two steps

1. Choose **Audio only** to record sound without capturing a screen or webcam. Select **Computer**, **Microphone** or both, then choose **M4A**, **MP3** or **WAV**. For video, select **Entire screen** for one monitor or **App window** for one window and check the preview.
2. Click **Start recording**. After three seconds the recorder minimizes. Stop with **Ctrl + Shift + F10**, the red tray menu, or by reopening the recorder and pressing **Stop recording**.

On Windows you can also focus an app and press **Ctrl + Shift + F9** to select its window for video. Switching apps keeps the original window selected. On macOS use Command in place of Ctrl. Linux uses the desktop selection dialog for video. Where global shortcuts are unavailable, reopen the recorder to stop. The window title shows elapsed time.

**Computer** records the default audio output, including sound from other apps. **Microphone** records your default microphone. Uncheck either to mute. Each slider runs from 0% to 500%. Click a percentage to type a value. A peak limiter protects the combined mix. Set levels before recording.

### Audio only

Choosing **Audio only** closes any screen and webcam previews. Check the level meters and keep at least one available input enabled above 0%. You can start while the computer is quiet. Click **Clear** to release the inputs.

The recorder saves one file in **Recordings**. If both inputs are on, you hear them together. The first recording defaults to **M4A**. The app remembers your last format, including after a restart.

| Format | Audio | Approximate size per hour |
| --- | --- | ---: |
| M4A | AAC at 160 kbps | 72 MB |
| MP3 | MP3 at 160 kbps | 72 MB |
| WAV | Uncompressed 16-bit stereo at 48 kHz | 691 MB |

Audio recordings skip **Create WhatsApp copy**. Your video settings stay in place.

### Echo reduction and webcam

With both sources enabled, the recorder automatically reduces speaker sound picked up by the microphone. It uses the computer audio as a reference before applying the volume sliders. The filter runs locally and applies to both the original video and WhatsApp copies. It can take a moment to adapt when playback starts or a device reconnects. If you still hear an echo, lower the speaker volume or use headphones.

Enable **Webcam** to preview the first camera, even before choosing a screen or window. **Starting webcam…** is normal during the first five seconds. The camera name appears when frames arrive. Choose a screen or window to record, then drag the camera picture and use the purple corner to resize it. The position and size are remembered. Enable the camera explicitly for each recording. **Clear** releases the preview devices.

If the camera fails, select **View details** for troubleshooting steps and the driver's message. **Retry** requests another attempt as soon as the driver responds. If access is denied, **Open camera settings** opens privacy controls on Windows, macOS or GNOME. On other Linux desktops, check the desktop's privacy settings and access to video devices.

## If a device disconnects

Recording continues while enabled devices reconnect. Computer audio follows
the default playback device. The microphone retries the original input. To choose
a different microphone before recording, change the system default, then toggle
**Microphone** off and on. Missing samples become silence. Disabled sources stay off.

An unavailable webcam disappears from the recording. The recorder retries the
same camera and restores its position and size when frames return. During capture,
check the recorder window or tray tooltip for warnings. The result screen lists
interruptions. Technical details are stored in `recorder.log` beside `settings.json`.

If video encoding stalls or fails, the recorder retries once with software encoding.
A gap may appear as a frozen picture. Joining footage across an encoder switch
requires re-encoding and can take longer. If the second encoder also fails, the
recorder tries to save the playable portion. Closing or minimizing the captured
window on Windows still ends recording.

If damaged audio prevents the final MP4 from being created, the recorder retries
with video alone. Check the results screen for the location of the original audio
and video segments. **Partial recording saved** means capture ended early.

## Files

The **Recordings** button opens the Screen Recorder folder in Videos (Movies on macOS). Audio and video files share this folder and use the date and time as their name.

If an audio recording fails to save, keep the indicated `.recording` folder. Look for `sound.mp3`, `sound.wav` or, for M4A, the original `sound.aac` stream. To wrap that stream in M4A without encoding again, run `ffmpeg -n -f aac -i sound.aac -c:a copy -bsf:a aac_adtstoasc recovered.m4a` from the recovery folder.

For video, the original MP4 keeps the entire frame, up to 1080p at 30 fps. A change in aspect ratio can add black padding. The window must remain open and unminimized. On Windows, minimizing the selected window ends the recording. Protected video may appear black. Keep the recorder minimized when capturing a whole display.

**Create WhatsApp copy** exports a local H.264 MP4 up to 720p, with AAC audio when enabled. If the compressed copy reaches 60,000,000 bytes, the recorder splits it into numbered clips below that limit. Clips are decoded and their combined video frame count checked before the app marks them ready. WhatsApp may compress video further. Nothing is uploaded or sent automatically.

Leave space for the video segments, final MP4 and share copies. If recording
is interrupted, keep the timestamped `.recording` folder. The numbered
`video-*.mp4` files hold the original video and `retry-*.mp4` files hold any
software fallback. Completed segments can be played individually. The last
fragment may be incomplete. `sound.aac` spans the recording when audio is enabled.

If finalization created `video.ffconcat` and there was no encoder switch, run this
from the recovery folder to save a new copy with FFmpeg. For silent recordings,
omit the second input and audio filter. Keep the source files until you verify playback.

```sh
ffmpeg -n -f concat -i video.ffconcat -i sound.aac -c copy -bsf:a aac_adtstoasc recovered.mp4
```

## Desktop builds

- **Windows x64** requires Windows 10 version 2004 or newer and a graphics driver supporting OpenGL. Extract the entire ZIP and run **Screen Recorder.exe**. Keep ffmpeg.exe beside it. No installation or OBS is required.
- **macOS 14.2+** uses ScreenCaptureKit and Core Audio. Grant screen and audio capture access in System Settings. Camera and microphone require permission when enabled. Local builds are ad hoc signed and have not been notarized.
- **Linux** requires a working ScreenCast portal, PipeWire, GStreamer with pipewiresrc, videoconvert and appsink, plus a desktop supporting the requested cursor and window modes. On Ubuntu install gstreamer1.0-pipewire, gstreamer1.0-plugins-base, an appropriate xdg-desktop-portal backend, and PipeWire. Changing the cursor setting can reopen the portal dialog. The Linux archive includes FFmpeg and uses system desktop and media libraries.

### Build and test

Use current stable Rust with a native linker and Python 3.11 or newer on the target OS. Windows requires the MSVC C++ build tools and Windows SDK. macOS requires Xcode with Swift. Linux development packages are listed in the desktop workflow. Use a virtual environment for Python.

```sh
python -m pip install imageio-ffmpeg==0.6.0
python scripts/package.py
```

The packaging script stages FFmpeg, builds the application, runs tests and creates a local archive under dist. For development use `cargo run --release` with FFmpeg beside the binary or on PATH. Use `cargo test --release` for unit tests and `cargo test --release -- --include-ignored` for the full media suite. The full suite includes a 510-second share export and a synthetic one-hour recording at accelerated speed. Test files stay in target/test-recordings.

For a real-time hour test, set the environment variable `RECORDER_REALTIME_HOUR=1`
and run `cargo test --release --locked continuous_hour -- --ignored --nocapture`.
The test generates changing video and audio pulses, prints progress every five
minutes, and decodes the resulting MP4 to check all 108,000 frames. It does not
access the desktop, webcam, or microphone.

For manual capture checks run `cargo run --release --example test_card` and capture the resulting window. Check that the timer moves, the complete green outline remains visible after resizing and all edges stay visible when another window covers the card. Test each cursor setting and audio source, device disconnection, a long recording, and denied permissions on each desktop before distributing builds.
