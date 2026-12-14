"""All installed data and shortcuts in these tests are redirected to a temporary user."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch, Mock

import launcher as app


class InstallerTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="Recorder ü ")
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.root = self.home / "Screen Recorder"
        self.source = self.home / "Proje ş"
        self.source.mkdir()
        self.script = self.source / "scripts/launcher.py"
        self.script.parent.mkdir()
        shutil.copy2(app.SCRIPT, self.script)
        for name in ("Cargo.toml", "Cargo.lock", "NOTICE.txt", "COPYING-FFmpeg.txt"):
            (self.source / name).write_text(name)
        self.code = self.source / "src/main.rs"
        self.code.parent.mkdir()
        self.code.write_text("fn main() {}")
        self.patch(patch.multiple(app, ROOT=self.root, STATE=self.root / "install.json",
                                 LOG=self.root / "update.log", SCRIPT=self.script))
        self.patch(patch.dict(os.environ, {"XDG_DATA_HOME": str(self.home / "data")}))
        self.patch(patch.object(Path, "home", return_value=self.home))
        self.patch(patch.object(shutil, "which", return_value=None))
        self.run = self.patch(patch.object(app, "run", side_effect=self.commands))
        self.build = self.patch(patch.object(app, "build_window",
                                           side_effect=lambda s, r: app.stage(s, r, lambda _: None)))
        self.root.mkdir()
        for folder in ("Desktop", "Programs"):
            (self.home / folder).mkdir()

    def patch(self, replacement):
        self.addCleanup(replacement.stop)
        return replacement.start()

    def commands(self, args, **kwargs):
        if args[0] == "powershell.exe":
            # Exercise real .lnk creation without touching the user's shortcuts.
            args[-1] = args[-1].replace("$shell.SpecialFolders.Item($folder)",
                                        "(Join-Path $env:SR_TEST $folder)")
            subprocess.run(args, env=dict(kwargs["env"], SR_TEST=str(self.home)), check=True)
        elif args[0] == "cargo":
            if self.code.read_text() == "broken":
                raise RuntimeError("compile failure")
            output = self.source / "target/release" / ("screen-recorder" + app.EXT)
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_bytes(self.code.read_bytes())
        elif args[0] == app.PYTHON:
            vendor = self.root / "vendor/imageio_ffmpeg/binaries"
            vendor.mkdir(parents=True)
            (vendor / "ffmpeg-test").write_text("encoder")

    def test_install_repair_update_and_uninstall(self):
        settings = self.home / "settings.json"
        settings.write_text("saved")
        app.launch(True)
        app.launch(True)
        links = list(self.home.rglob("*.lnk" if app.WINDOWS else "*.desktop"))
        self.assertEqual(len(links), 2)
        if app.WINDOWS:
            self.verify_windows_links()
            # Simulate an installation from before AppUserModelID support.
            (self.root / "shortcut-id").unlink()
            for link in links:
                link.unlink()
        with patch.object(app, "supervise", return_value=None) as supervisor:
            app.launch()
            self.build.assert_not_called()
            if app.WINDOWS:
                self.verify_windows_links()
            old = app.installed()[1]
            self.code.write_text("fn main() { }")
            app.launch()
            self.build.assert_called_once()
            _, current, previous = app.installed()
            self.assertEqual(old, previous)
            self.assertNotEqual(current, previous)
            if app.WINDOWS:
                self.verify_windows_links()
            self.code.write_text("broken")
            app.launch()
            self.assertEqual(supervisor.call_args.args[1], current)
            self.assertIn("compile failure", supervisor.call_args.args[3])
            self.source.rename(self.home / "moved")
            app.launch()
            self.assertEqual(supervisor.call_args.args[1], current)
            supervisor.side_effect = [app.StartupError("failed to start"), None]
            app.launch()
            self.assertEqual(app.installed()[1], previous)
        app.uninstall()
        self.assertTrue(all(not link.exists() for link in links))
        self.assertFalse(app.STATE.exists())
        self.assertEqual(settings.read_text(), "saved")

    def verify_windows_links(self):
        script = r"""
        $ErrorActionPreference = 'Stop'
        $shell = New-Object -ComObject Shell.Application
        $wsh = New-Object -ComObject WScript.Shell
        foreach ($folder in 'Desktop','Programs') {
            $dir = Join-Path $env:SR_TEST $folder
            $file = $shell.NameSpace($dir).ParseName('Screen Recorder.lnk')
            $id = $file.ExtendedProperty('System.AppUserModel.ID')
            if ($id -cne 'Korhag.ScreenRecorder.Desktop') { throw "Wrong AppUserModelID $id" }
            $link = $wsh.CreateShortcut($file.Path)
            if ($link.TargetPath -ne $env:SR_PYTHON) { throw $link.TargetPath }
            if ($link.Arguments -ne $env:SR_ARGS) { throw $link.Arguments }
            if ($link.IconLocation -ne "$env:SR_ROOT\recorder.ico,0") { throw $link.IconLocation }
        }"""
        subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script],
                       env=dict(os.environ, SR_TEST=str(self.home), SR_ROOT=str(self.root),
                                SR_PYTHON=str(app.PYTHON.with_name("pythonw.exe")),
                                SR_ARGS=f'-I "{self.root / "launcher.py"}"'), check=True)

    def test_workspace_and_lock(self):
        before = app.revision(self.source)
        (self.source / "target").mkdir()
        (self.source / "target/test").write_text("ignored")
        self.assertEqual(before, app.revision(self.source))
        self.script.write_text("# new launcher")
        self.assertNotEqual(before, app.revision(self.source))
        with app.exclusive(), self.assertRaises(RuntimeError), app.exclusive():
            self.fail("duplicate launch")

    def test_running_update(self):
        current = app.stage(self.source, app.revision(self.source), lambda _: None)
        session = self.root / "session"
        session.mkdir()
        (session / "started").touch()
        self.code.write_text("new code")
        child = Mock(returncode=0)
        def poll():
            status = json.loads((session / "status.json").read_text())
            if status["ready"]:
                (session / "restart").touch()
                return 0
            if status["available"]:
                (session / "update").touch()
            return None
        with patch.object(app.subprocess, "Popen", return_value=child), patch.object(app.time, "sleep"):
            child.poll.side_effect = lambda: poll() if child.poll.call_count <= 3 else self.fail()
            new = app.supervise(self.source, current, session)
        self.assertEqual((new / app.APP).read_text(), "new code")
        self.assertEqual((current / app.APP).read_text(), "fn main() {}")

    @unittest.skipUnless(shutil.which("cargo"), "requires Rust")
    def test_real_cargo_update_and_compiler_failure(self):
        # Build a tiny offline project in a Unicode path. Stand in for FFmpeg
        # with the same executable so this test needs no network or desktop.
        (self.source / "Cargo.toml").write_text(
            '[package]\nname="screen-recorder"\nversion="0.1.0"\nedition="2021"\n')
        (self.source / "Cargo.lock").unlink()
        subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=self.source, check=True)
        vendor = self.root / "vendor/imageio_ffmpeg/binaries"
        vendor.mkdir(parents=True)
        def commands(args, **kwargs):
            if args[0] == "powershell.exe":
                self.commands(args, **kwargs)
            elif args[0] == "cargo":
                subprocess.run(args, check=True, **kwargs)
                binary = self.source / "target/release" / ("screen-recorder" + app.EXT)
                shutil.copy2(binary, vendor / ("ffmpeg-test" + app.EXT))
            else:
                subprocess.run(args, check=True, **kwargs)
        self.run.side_effect = commands
        first = app.stage(self.source, app.revision(self.source), lambda _: None)
        app.activate(self.source, first, None)
        with patch.object(app, "supervise", return_value=None) as supervisor:
            self.code.write_text('fn main() { println!("updated"); }')
            app.launch()
            _, updated, previous = app.installed()
            self.assertEqual(previous, first)
            self.assertEqual(subprocess.check_output([updated / app.APP]).strip(), b"updated")
            self.code.write_text("broken")
            app.launch()
            self.assertEqual(supervisor.call_args.args[1], updated)
            self.assertTrue(supervisor.call_args.args[3])
            self.assertEqual(app.installed()[1], updated)


if __name__ == "__main__":
    unittest.main()
