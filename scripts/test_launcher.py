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

    def simulate(self, *actions):
        """Drive the real launcher, standing in for the recorder's session signals."""
        steps = iter(actions)
        statuses = []

        def start(args, *, env, **kwargs):
            session = Path(env["SCREEN_RECORDER_SESSION"])

            def poll():
                statuses.append(json.loads((session / "status.json").read_text()))
                action = next(steps)
                if action and action != "exit":
                    (session / action).touch()
                return 0 if action in ("exit", "restart") else None

            child = Mock(returncode=0)
            child.poll.side_effect = poll
            return child

        with patch.object(app, "subprocess") as process, patch.object(app.time, "sleep"):
            process.Popen.side_effect = start
            app.launch()
        self.assertEqual(list(steps), [])
        return statuses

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
        self.simulate("started", "exit")
        if app.WINDOWS:
            self.verify_windows_links()
        old = app.installed()[1]
        self.code.write_text("fn main() { }")
        statuses = self.simulate("started", "update", "restart", "started", "exit")
        self.assertTrue(statuses[1]["available"])
        self.assertTrue(statuses[2]["ready"])
        self.assertFalse(statuses[-1]["available"])
        _, current, previous = app.installed()
        self.assertEqual(old, previous)
        self.assertNotEqual(current, previous)
        if app.WINDOWS:
            self.verify_windows_links()
        self.source.rename(self.home / "moved")
        status = self.simulate("started", "exit")[-1]
        self.assertFalse(status["available"])
        self.assertTrue(status["error"])
        self.assertEqual(app.installed()[1], current)
        # A build that exits before its first frame rolls back to the last working one.
        self.simulate("exit", "started", "exit")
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

    def test_windows_programs_folder_and_legacy_installations(self):
        preferred = self.home / "Programs/ScreenRecorder"
        legacy = self.home / "ScreenRecorder"
        self.assertEqual(app.windows_root(self.home), preferred)
        legacy.mkdir()
        (legacy / "install.json").touch()
        self.assertEqual(app.windows_root(self.home), legacy)
        preferred.mkdir()
        (preferred / "install.json").touch()
        self.assertEqual(app.windows_root(self.home), preferred)

    def test_check_once_after_opening_and_again_on_request(self):
        current = app.stage(self.source, app.revision(self.source), lambda _: None)
        app.activate(self.source, current, None)
        (self.root / "shortcut-id").touch()
        self.code.write_text("new code")
        with patch.object(app, "stage") as build, patch.object(app, "revision", wraps=app.revision) as read:
            with patch.object(app.time, "monotonic", side_effect=range(0, 1000, 60)):
                statuses = self.simulate(None, "started", None, None, "check", "exit")
            self.assertFalse(statuses[1]["available"])
            self.assertTrue(statuses[2]["available"])
            self.assertEqual(read.call_count, 2)
            build.assert_not_called()
        self.assertEqual(app.installed()[1], current)

    def test_update_uses_latest_files_and_recovers_from_failure(self):
        current = app.stage(self.source, app.revision(self.source), lambda _: None)
        app.activate(self.source, current, None)
        (self.root / "shortcut-id").touch()
        self.code.write_text("broken")
        failed = self.simulate("started", "update", "exit")[-1]
        self.assertIn("compile failure", failed["error"])
        self.assertTrue(failed["available"])
        self.assertFalse(failed["ready"] or failed["busy"])
        self.assertEqual(app.installed()[1], current)
        self.code.write_text("fixed")
        self.simulate("started", "update", "restart", "started", "exit")
        self.assertEqual((app.installed()[1] / app.APP).read_text(), "fixed")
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
        (self.root / "shortcut-id").touch()
        self.code.write_text('fn main() { println!("updated"); }')
        self.simulate("started", "update", "restart", "started", "exit")
        _, updated, previous = app.installed()
        self.assertEqual(previous, first)
        self.assertEqual(subprocess.check_output([updated / app.APP]).strip(), b"updated")
        self.code.write_text("broken")
        failed = self.simulate("started", "update", "exit")[-1]
        self.assertTrue(failed["error"])
        self.assertEqual(app.installed()[1], updated)


if __name__ == "__main__":
    unittest.main()
