# Screen Recorder

## Record in two steps

1. Select **Entire screen** for one monitor or **App window** for one window. Check the preview. On Windows you can also focus an app and press **Ctrl + Shift + F9**. Switching apps keeps the original window selected.
2. Click **Start recording**. After three seconds the recorder minimizes. Stop with **Ctrl + Shift + F10**, the red tray menu, or by reopening the recorder and pressing **Stop recording**.

On macOS use Command in place of Ctrl. Linux uses the desktop selection dialog. Where global shortcuts are unavailable, reopen the recorder to stop. The window title shows elapsed time.

**Computer** records the default audio output, including sound from other apps. **Microphone** records your default microphone. Uncheck either to mute. Each slider runs from 0% to 500%. Click a percentage to type a value. A peak limiter protects the combined mix. Set levels before recording. Use headphones to avoid recording speaker sound twice.

Enable **Webcam** to use the first camera. Drag its picture in the preview and use the purple corner to resize it. The position and size are remembered. Enable the camera explicitly for each recording. **Clear** releases the preview devices.

## Files

The **Recordings** button opens the Screen Recorder folder in Videos (Movies on macOS). The original MP4 keeps the entire frame, up to 1080p at 30 fps. A change in aspect ratio can add black padding. The window must remain open and unminimized. On Windows, minimizing the selected window ends the recording. Protected video may appear black. Keep the recorder minimized when capturing a whole display.

**Create WhatsApp copy** exports a local H.264 MP4 up to 720p, with AAC audio when enabled. If the compressed copy reaches 60,000,000 bytes, the recorder splits it into numbered clips below that limit. Clips are decoded and their combined video frame count checked before the app marks them ready. WhatsApp may compress video further. Nothing is uploaded or sent automatically.

Leave space for the recording, its final MP4 and the share copies. If recording is interrupted, look inside the timestamped .recording folder for video.mp4 and sound.aac. Completed video fragments may be playable. After freeing space, recover to a new name with the bundled FFmpeg, for example from that working folder

```sh
ffmpeg -n -i video.mp4 -i sound.aac -c copy -bsf:a aac_adtstoasc recovered.mp4
```

For silent recordings use `ffmpeg -n -i video.mp4 -c copy recovered.mp4`. Incomplete fragments may be lost. Never overwrite the original.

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

The packaging script stages FFmpeg, builds the application, runs tests and creates a local archive under dist. For development use `cargo run --release` with FFmpeg beside the binary or on PATH. Use `cargo test --release` for unit tests and `cargo test --release -- --include-ignored` for the full media suite. The full suite includes a generated 510-second recording. Test files stay in target/test-recordings.

For manual capture checks run `cargo run --release --example test_card` and capture the resulting window. Check that the timer moves, the complete green outline remains visible after resizing and all edges stay visible when another window covers the card. Test each cursor setting and audio source, device disconnection, a long recording, and denied permissions on each desktop before distributing builds.
