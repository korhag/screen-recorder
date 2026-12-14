"""Run with Python 3.11+ on the target host. No Python is required at runtime."""
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import sys
import tomllib
import zipfile

root = Path(__file__).resolve().parents[1]
os.chdir(root)
release = root / "target" / "release"
dist = root / "dist"
dist.mkdir(exist_ok=True)
windows = sys.platform == "win32"
mac = sys.platform == "darwin"
ext = ".exe" if windows else ""
encoder = release / ("ffmpeg" + ext)
release.mkdir(parents=True, exist_ok=True)
if not encoder.exists():
    import imageio_ffmpeg
    shutil.copy2(imageio_ffmpeg.get_ffmpeg_exe(), encoder)
encoder.chmod(0o755)
subprocess.run(["cargo", "build", "--release", "--locked"], check=True)
subprocess.run(["cargo", "test", "--release", "--locked", "--", "--include-ignored", "--skip", "long_share", "--skip", "continuous_hour"], check=True)

version = platform.system() + "-" + platform.machine().lower()
base = dist / ("Screen Recorder.app" if mac else "Screen Recorder")
bin_dir = base / "Contents" / "MacOS" if mac else base
docs_dir = base / "Contents" / "Resources" if mac else base
for path in (bin_dir, docs_dir):
    path.mkdir(parents=True, exist_ok=True)
app = bin_dir / ("Screen Recorder" + ext)
shutil.copy2(release / ("screen-recorder" + ext), app)
shutil.copy2(encoder, bin_dir / encoder.name)
for doc in ["README.md","CHANGELOG.md","COPYING-FFmpeg.txt","NOTICE.txt"]:
    shutil.copy2(root / doc, docs_dir / doc)
archive = dist / f"Screen-Recorder-{version}.zip"
if mac:
    with (base / "Contents" / "Info.plist").open("wb") as plist:
        plistlib.dump(dict(CFBundleName="Screen Recorder", CFBundleExecutable=app.name,
            CFBundleIdentifier="local.screenrecorder.desktop", CFBundleVersion="1",
            CFBundleShortVersionString=tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"], CFBundlePackageType="APPL",
            LSMinimumSystemVersion="14.2", NSHighResolutionCapable=True,
            NSCameraUsageDescription="Overlay your webcam when you turn it on.",
            NSMicrophoneUsageDescription="Record narration when you enable the microphone.",
            NSAudioCaptureUsageDescription="Record computer sound when enabled."), plist)
    subprocess.run(["codesign","--force","--deep","--sign","-",str(base)],check=True)
    subprocess.run(["ditto","-c","-k","--keepParent",str(base),str(archive)],check=True)
else:
    with zipfile.ZipFile(archive,"w",zipfile.ZIP_DEFLATED,compresslevel=7) as out:
        for path in sorted(base.iterdir()):
            if path.is_file():
                out.write(path,path.relative_to(dist))
print(archive)
