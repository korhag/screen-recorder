"""Per-user installer and supervisor. Only the supervisor writes installed builds."""
import contextlib
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import traceback

WINDOWS = sys.platform == "win32"
EXT = ".exe" if WINDOWS else ""
APP = "Screen Recorder" + EXT
FFMPEG = "ffmpeg" + EXT
ROOT = (Path(os.environ["LOCALAPPDATA"]) / "ScreenRecorder" if WINDOWS else
        Path.home() / ".local/share/screen-recorder")
STATE = ROOT / "install.json"
LOG = ROOT / "update.log"
HIDDEN = subprocess.CREATE_NO_WINDOW if WINDOWS else 0
PYTHON = Path(sys.executable)
SCRIPT = Path(__file__).resolve()
APP_ID = "Korhag.ScreenRecorder.Desktop"


def atomic(path, data):
    temp = path.with_suffix(path.suffix + ".new")
    temp.write_bytes(data)
    for attempt in range(10):
        try:
            temp.replace(path)
            return
        except PermissionError:  # Windows readers can briefly block replacement
            if attempt == 9:
                raise
            time.sleep(.05)


def write_json(path, data):
    atomic(path, json.dumps(data).encode())


@contextlib.contextmanager
def exclusive():
    ROOT.mkdir(parents=True, exist_ok=True)
    with (ROOT / "launcher.lock").open("a+b") as lock:
        try:
            if WINDOWS:
                import msvcrt
                lock.seek(0)
                msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as exc:
            raise RuntimeError("Close Screen Recorder or wait for installation to finish.") from exc
        yield


def revision(source):
    files = [source / name for name in ("Cargo.toml", "Cargo.lock", "src/main.rs",
             "scripts/launcher.py", "NOTICE.txt", "COPYING-FFmpeg.txt")]
    files.extend((source / "src").rglob("*"))
    files.extend(source / name for name in ("build.rs", ".cargo/config", ".cargo/config.toml",
                 "rust-toolchain", "rust-toolchain.toml") if (source / name).is_file())
    digest = hashlib.sha256()
    for path in sorted(set(files)):
        if not path.is_dir():
            digest.update(path.relative_to(source).as_posix().encode() + b"\0")
            digest.update(hashlib.sha256(path.read_bytes()).digest())
    return digest.hexdigest()


def run(args, **kwargs):
    with LOG.open("ab") as log:
        result = subprocess.run(args, stdout=log, stderr=subprocess.STDOUT,
                                creationflags=HIDDEN, **kwargs)
    if result.returncode:
        raise RuntimeError(f"{Path(args[0]).name} failed. See {LOG}")


def stage(source, expected, progress):
    cargo_bin = str(Path.home() / ".cargo/bin")
    if cargo_bin not in os.environ["PATH"].split(os.pathsep):
        os.environ["PATH"] = cargo_bin + os.pathsep + os.environ["PATH"]
    target = source / "target"
    LOG.write_text("")
    progress("Building the recorder. The first build can take several minutes.")
    run(["cargo", "build", "--release", "--locked", "--target-dir", target],
        cwd=source, env=dict(os.environ, CARGO_PROFILE_RELEASE_INCREMENTAL="true"))
    progress("Preparing FFmpeg...")
    vendor = ROOT / "vendor"
    if not list(vendor.glob("imageio_ffmpeg/binaries/ffmpeg-*")):
        run([PYTHON, "-I", "-m", "pip", "install", "--target", vendor, "--upgrade",
             "--only-binary=:all:", "imageio-ffmpeg==0.6.0"])
    encoder = next((vendor / "imageio_ffmpeg/binaries").glob("ffmpeg-*"))
    builds = ROOT / "builds"
    builds.mkdir(exist_ok=True)
    dest = Path(tempfile.mkdtemp(prefix=expected[:12] + "-", dir=builds))
    try:
        shutil.copy2(target / "release" / ("screen-recorder" + EXT), dest / APP)
        shutil.copy2(encoder, dest / FFMPEG)
        (dest / FFMPEG).chmod(0o755)
        for name in ("NOTICE.txt", "COPYING-FFmpeg.txt", "scripts/launcher.py"):
            shutil.copy2(source / name, dest / Path(name).name)
        progress("Verifying the new build...")
        compile((dest / "launcher.py").read_bytes(), "launcher.py", "exec")
        run([dest / FFMPEG, "-version"], timeout=20)
        run([dest / APP, "--verify-install"], timeout=30)
        if revision(source) != expected:
            raise RuntimeError("Source changed during the build. Check for updates again.")
        write_json(dest / "revision.json", expected)
        return dest
    except Exception:
        shutil.rmtree(dest, ignore_errors=True)
        raise


def activate(source, dest, previous):
    atomic(ROOT / "launcher.py", (dest / "launcher.py").read_bytes())
    write_json(STATE, dict(source=str(source), current=dest.name,
                           previous=previous.name if previous else None))
    for folder in dest.parent.iterdir():
        if folder not in (dest, previous) and (folder / "revision.json").is_file():
            shutil.rmtree(folder, ignore_errors=True)


def shortcuts(remove=False):
    launcher = ROOT / "launcher.py"
    if WINDOWS:
        # WScript.Shell only exposes the basic shortcut fields. Save the explicit
        # AppUserModelID on the shell link itself, never on the Python host.
        script = r"""
        $ErrorActionPreference = 'Stop'
        if ($env:SR_REMOVE -ne '1') {
            Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;

public static class RecorderLink {
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    public struct Key { public Guid format; public uint id; }

    [StructLayout(LayoutKind.Explicit, Size = 24)]
    public struct Value {
        [FieldOffset(0)] public ushort type;
        [FieldOffset(8)] public IntPtr text;
    }

    [ComImport, Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99"),
     InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IPropertyStore {
        void GetCount(out uint count);
        void GetAt(uint index, out Key key);
        void GetValue(ref Key key, out Value value);
        void SetValue(ref Key key, ref Value value);
        void Commit();
    }

    public static void SetIdentity(string path, string appId) {
        var clsid = new Guid("00021401-0000-0000-C000-000000000046");
        var link = (IPersistFile)Activator.CreateInstance(Type.GetTypeFromCLSID(clsid));
        link.Load(path, 2);
        var key = new Key { format = new Guid("9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3"), id = 5 };
        var value = new Value { type = (ushort)VarEnum.VT_LPWSTR,
            text = Marshal.StringToCoTaskMemUni(appId) };
        try {
            ((IPropertyStore)link).SetValue(ref key, ref value);
            link.Save(path, true);
        } finally {
            Marshal.FreeCoTaskMem(value.text);
            Marshal.ReleaseComObject(link);
        }
    }
}
'@
        }
        $shell = New-Object -ComObject WScript.Shell
        foreach ($folder in 'Desktop','Programs') {
            $path = Join-Path $shell.SpecialFolders.Item($folder) 'Screen Recorder.lnk'
            if ($env:SR_REMOVE -eq '1') {
                if (Test-Path -LiteralPath $path) {
                    if ($shell.CreateShortcut($path).Arguments -eq $env:SR_ARGS) {
                        Remove-Item -LiteralPath $path
                    }
                }
            } else {
                $link = $shell.CreateShortcut($path)
                $link.TargetPath = $env:SR_PYTHON
                $link.Arguments = $env:SR_ARGS
                $link.WorkingDirectory = $env:SR_ROOT
                $link.IconLocation = "$env:SR_ROOT\recorder.ico,0"
                $link.Save()
                [RecorderLink]::SetIdentity($path, $env:SR_APP_ID)
            }
        }"""
        run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script],
            env=dict(os.environ, SR_REMOVE=str(int(remove)), SR_ROOT=str(ROOT), SR_APP_ID=APP_ID,
                     SR_PYTHON=str(PYTHON.with_name("pythonw.exe")), SR_ARGS=f'-I "{launcher}"'))
    else:
        desktop = Path.home() / "Desktop"
        if shutil.which("xdg-user-dir"):
            location = subprocess.check_output(["xdg-user-dir", "DESKTOP"], text=True).strip()
            if location:
                desktop = Path(location)
        apps = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local/share")) / "applications"
        def quote(path):
            value = str(path).replace("%", "%%")
            for char in ('\\', '"', '$', chr(96)):
                value = value.replace(char, '\\' + char)
            return '"' + value.replace('\\', '\\\\') + '"'
        entry = ("[Desktop Entry]\nType=Application\nName=Screen Recorder\n"
                 f"Exec={quote(PYTHON)} -I {quote(launcher)}\n"
                 f"Icon={ROOT}/recorder.png\nTerminal=false\nCategories=AudioVideo;Recorder;\n")
        for folder in (apps, desktop):
            if folder == Path.home():
                continue
            path = folder / "screen-recorder.desktop"
            if remove:
                if path.is_file() and quote(launcher) in path.read_text():
                    path.unlink()
            else:
                folder.mkdir(parents=True, exist_ok=True)
                path.write_text(entry)
                path.chmod(0o755)
                if folder == desktop and shutil.which("gio"):
                    subprocess.run(["gio", "set", path, "metadata::trusted", "true"], check=False)


def icon():
    import struct
    import zlib
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))
    pixels = bytearray()
    for y in range(64):
        pixels.append(0)
        for x in range(64):
            radius = ((x - 31.5)**2 + (y - 31.5)**2)**.5
            pixels.extend(bytes(4) if radius > 31 else b"\xff"*4 if 17 <= radius <= 26
                          else bytes((238, 58, 77, 255)))
    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", 64, 64, 8, 6, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))
    if WINDOWS:
        header = struct.pack("<3H4B2H2I", 0, 1, 1, 64, 64, 0, 0, 1, 32, len(png), 22)
        atomic(ROOT / "recorder.ico", header + png)
    else:
        atomic(ROOT / "recorder.png", png)



def build_window(source, expected):
    import tkinter as tk
    from tkinter import ttk
    from concurrent.futures import ThreadPoolExecutor
    from queue import SimpleQueue
    window = tk.Tk()
    window.title("Updating Screen Recorder")
    window.protocol("WM_DELETE_WINDOW", window.iconify)
    label = ttk.Label(window, text="Checking workspace…", width=55, wraplength=360, padding=16)
    label.pack()
    bar = ttk.Progressbar(window, mode="indeterminate")
    bar.pack(fill="x", padx=16, pady=12)
    bar.start()
    messages = SimpleQueue()
    with ThreadPoolExecutor(1) as worker:
        job = worker.submit(stage, source, expected, messages.put)
        def refresh():
            while not messages.empty():
                label.config(text=messages.get())
            if job.done():
                window.destroy()
            else:
                window.after(150, refresh)
        refresh()
        window.mainloop()
        return job.result()


class StartupError(RuntimeError):
    pass


def supervise(source, current, session, error=""):
    running = json.loads((current / "revision.json").read_text())
    status = dict(running=running[:10], available=False, error=error, ready=False, busy=False,
                  message="Checking workspace…")

    def report(message, **changes):
        status.update(changes, message=message)
        write_json(session / "status.json", status)

    report(status["message"])
    try:
        child = subprocess.Popen([current / APP], cwd=current, creationflags=HIDDEN,
                                 env=dict(os.environ, SCREEN_RECORDER_SESSION=str(session)))
    except OSError as exc:
        raise StartupError(str(exc)) from exc
    deadline = 0
    candidate = None
    while child.poll() is None:
        check = session / "check"
        update = session / "update"
        if not candidate and (time.monotonic() >= deadline or check.exists() or update.exists()):
            manual = check.exists()
            check.unlink(missing_ok=True)
            requested = update.exists()
            update.unlink(missing_ok=True)
            try:
                expected = revision(source)
                if manual or requested or running == expected:
                    status["error"] = ""
                if running == expected:
                    report("Up to date.", available=False)
                elif requested:
                    status.update(busy=True, available=False)
                    candidate = stage(source, expected, report)
                    report("Update ready. Restarting when idle…", busy=False, ready=True)
                else:
                    report(f"Build {expected[:10]} is available.", available=True)
            except Exception as exc:
                report("Update failed. Check the project folder and retry.", busy=False,
                       error=str(exc), available=requested)
            deadline = time.monotonic() + 30
        time.sleep(.35)
    if not (session / "started").exists():
        raise StartupError(f"Build {running[:10]} failed to open. Run the installer to repair.")
    if child.returncode == 0 and (session / "restart").exists():
        return candidate
    if child.returncode:
        raise RuntimeError(f"Recorder exited with code {child.returncode}.")
    return None


def installed():
    state = json.loads(STATE.read_text()) if STATE.exists() else {}
    def lookup(key):
        name = state.get(key)
        if name and Path(name).name == name:
            path = ROOT / "builds" / name
            if all((path / file).is_file() for file in (APP, FFMPEG, "revision.json", "launcher.py")):
                return path
    return state, lookup("current"), lookup("previous")


def launch(install=False):
    state, current, previous = installed()
    if not current:
        current, previous = previous, None
    source = SCRIPT.parents[1] if install else Path(state["source"])
    error = ""
    try:
        expected = revision(source)
        if install or not current or json.loads((current / "revision.json").read_text()) != expected:
            if install:
                candidate = stage(source, expected, lambda msg: print(msg, flush=True))
            else:
                candidate = build_window(source, expected)
            activate(source, candidate, current)
            previous, current = current, candidate
    except Exception as exc:
        if install or not current:
            raise
        error = str(exc)
    # Older launchers only refreshed the executable and launcher.py during updates.
    # Migrate their links once, without rewriting shortcuts on every app launch.
    marker = ROOT / "shortcut-id"
    if install or (WINDOWS and not marker.exists()):
        try:
            icon()
            shortcuts()
            if WINDOWS:
                atomic(marker, APP_ID.encode())
        except Exception as exc:
            if install:
                raise
            error = f"Shortcut repair failed. Run Install.cmd again. {exc}"
    if install:
        print("Installed. Opening Screen Recorder...", flush=True)
        return
    while True:
        with tempfile.TemporaryDirectory(dir=ROOT) as temp:
            try:
                candidate = supervise(source, current, Path(temp), error)
            except StartupError as exc:
                if not previous:
                    raise
                candidate, error = previous, str(exc)
                current = None
            else:
                error = ""
        if not candidate:
            return
        activate(source, candidate, current)
        previous, current = current, candidate


def uninstall():
    if not STATE.exists():
        return
    shortcuts(remove=True)
    for name in ("builds", "vendor"):
        if (ROOT / name).exists():
            shutil.rmtree(ROOT / name)
    for name in ("launcher.py", "recorder.ico", "recorder.png", "shortcut-id", "update.log", "install.json"):
        (ROOT / name).unlink(missing_ok=True)
    print("Screen Recorder removed. Recordings and preferences were kept.")


def main():
    operation = sys.argv[1:] or ["launch"]
    try:
        with exclusive():
            if operation == ["uninstall"]:
                uninstall()
            elif operation in (["install"], ["launch"]):
                launch(operation == ["install"])
            else:
                raise ValueError("Expected install, launch or uninstall.")
        if operation == ["install"]:
            python = PYTHON.with_name("pythonw.exe") if WINDOWS else PYTHON
            subprocess.Popen([python, "-I", ROOT / "launcher.py"], cwd=ROOT,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL, creationflags=HIDDEN,
                             start_new_session=not WINDOWS)
    except Exception as exc:
        if sys.stderr:
            traceback.print_exc()
        if operation == ["launch"] or not sys.stderr:
            from tkinter import messagebox
            messagebox.showerror("Screen Recorder", str(exc))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
