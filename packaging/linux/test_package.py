"""Archive/schema regressions only. Fixtures are temporary and never release artifacts."""
import contextlib
import importlib.util
import io
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("desktop_package_checks", HERE / "check.py")
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.work = Path(self.tmp.name)
        self.pkg = self.work / "schema-fixture"
        self.ctrl = self.pkg / "DEBIAN"
        self.ctrl.mkdir(parents=True)
        (self.ctrl / "control").write_text(
            "Package: screen-share\nVersion: 0~fixture\nArchitecture: amd64\n"
            "Maintainer: Fixture <fixture@invalid.example>\nDescription: schema fixture only\n")
        (self.ctrl / "md5sums").write_text("fixture\n")
        for name, mode in check.payload().items():
            path = self.pkg / name
            path.parent.mkdir(mode=0o755, parents=True, exist_ok=True)
            if isinstance(mode, str):
                path.symlink_to(mode)
            elif name in (check.GUI, check.SIGNAL):
                # Valid native ELF header for the envelope test only. The separate
                # build-time identity test below explicitly rejects this program.
                shutil.copyfile("/usr/bin/true", path)
                path.chmod(mode)
            else:
                path.write_bytes(b"test data")
                path.chmod(mode)
        for path in self.pkg.rglob("*"):
            if path.is_dir():
                path.chmod(0o755)
        self.pkg.chmod(0o755)
        for f in self.ctrl.iterdir():
            f.chmod(0o644)

    def archive(self):
        deb = self.work / "archive-schema-fixture-not-an-app.deb"
        subprocess.run(["dpkg-deb", "--root-owner-group", "--build", str(self.pkg), str(deb)],
                       stdout=subprocess.DEVNULL, check=True)
        return deb

    def test_explicit_payload_and_modes(self):
        with contextlib.redirect_stdout(io.StringIO()):
            check.audit(self.archive())

    def test_test_module_is_not_in_installer(self):
        (self.pkg / f"{check.APP}/linux_host/test_secret.py").write_text("unused fixture")
        with self.assertRaisesRegex(SystemExit, "Unexpected archive member"):
            check.audit(self.archive())

    def test_wrong_application_menu_link(self):
        link = self.pkg / check.LINK
        link.unlink()
        link.symlink_to("../lib/screen-share/linux_host/launcher.py")
        with self.assertRaisesRegex(SystemExit, "Wrong desktop link"):
            check.audit(self.archive())

    def test_no_privileged_install_scripts(self):
        path = self.ctrl / "postinst"
        path.write_text("#!/bin/sh\nexit 0\n")
        path.chmod(0o755)
        with self.assertRaisesRegex(SystemExit, "Unexpected archive member"):
            check.audit(self.archive())

    def test_missing_native_bridge(self):
        (self.pkg / f"{check.APP}/linux_host/desktop_bridge.py").unlink()
        with self.assertRaisesRegex(SystemExit, "Missing archive members"):
            check.audit(self.archive())

    def test_no_shell_wrapper_in_place_of_gui(self):
        (self.pkg / check.GUI).write_text("#!/bin/sh\nexit 0\n")
        with self.assertRaisesRegex(SystemExit, "Not an amd64 ELF"):
            check.audit(self.archive())

    def test_build_rejects_unrelated_elf(self):
        root = self.work / "source"
        dist = root / "frontend/dist"
        (dist / "assets").mkdir(parents=True)
        icon = root / "crates/ss-app/assets/icons/sun.svg"
        icon.parent.mkdir(parents=True)
        icon.write_bytes(b"fake icon marker only for this negative test")
        for file in ("entry.js", "entry.css"):
            (dist / "assets" / file).write_text("fixture")
        (dist / "index.html").write_text('<div id="device-dialog"></div>'
            '<script type="module" src="./assets/entry.js"></script>'
            '<link rel="stylesheet" href="./assets/entry.css">')
        for name in ("host", "clock"):
            (dist / f"{name}.html").write_text("fixture")
        with self.assertRaisesRegex(SystemExit, "refusing a CLI substitute"):
            check.binaries(root, self.pkg / check.APP)


if __name__ == "__main__":
    unittest.main()
