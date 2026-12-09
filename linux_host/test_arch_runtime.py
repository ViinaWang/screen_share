import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from arch_runtime import ABI, CAPSULE, MANIFEST, MODULES, CapsuleError, allowed_member, verify_arch_runtime


class ArchRuntimeTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.app = Path(self.temp.name)
        self.root = self.app / CAPSULE
        self.marker = self.app / MANIFEST

    def create(self):
        self.root.mkdir()
        self.files = {}
        for module in MODULES:
            name = f"{module}/__init__.py"
            leaf = self.root / name
            leaf.parent.mkdir()
            leaf.write_bytes(b"# unit fixture\n")
            self.files[name] = hashlib.sha256(leaf.read_bytes()).hexdigest()
        self.update()

    def update(self):
        self.marker.write_text(json.dumps({"abi": ABI, "files": self.files}))

    def test_no_capsule_never_changes_the_standard_route(self):
        self.assertIsNone(verify_arch_runtime(self.app))
        self.root.mkdir()
        with self.assertRaises(CapsuleError):
            verify_arch_runtime(self.app)

    def test_valid_then_missing_or_modified(self):
        self.create()
        self.assertEqual(verify_arch_runtime(self.app), self.root)
        leaf = self.root / "aiortc/__init__.py"
        leaf.write_bytes(b"# changed\n")
        with self.assertRaises(CapsuleError):
            verify_arch_runtime(self.app)
        leaf.unlink()
        with self.assertRaises(CapsuleError):
            verify_arch_runtime(self.app)

    def test_rejects_links_wrong_owner_and_other_writers(self):
        self.create()
        with patch("arch_runtime.os.geteuid", return_value=2**30):
            with self.assertRaises(CapsuleError):
                verify_arch_runtime(self.app)
        leaf = self.root / "aiortc/__init__.py"
        leaf.chmod(0o666)
        with self.assertRaises(CapsuleError):
            verify_arch_runtime(self.app)
        leaf.unlink()
        leaf.symlink_to(self.root / "aioice/__init__.py")
        with self.assertRaises(CapsuleError):
            verify_arch_runtime(self.app)

    def test_rejects_unknown_namespace_even_with_matching_digest(self):
        self.create()
        folder = self.root / "av"
        folder.mkdir()
        leaf = folder / "__init__.py"
        leaf.write_bytes(b"# unsafe shadow\n")
        self.files["av/__init__.py"] = hashlib.sha256(leaf.read_bytes()).hexdigest()
        self.update()
        with self.assertRaises(CapsuleError):
            verify_arch_runtime(self.app)

    def test_rejects_extra_directory_and_duplicate_manifest_field(self):
        self.create()
        folder = self.root / "unexpected"
        folder.mkdir()
        with self.assertRaises(CapsuleError):
            verify_arch_runtime(self.app)
        folder.rmdir()
        self.marker.write_text(f'{{"abi":"{ABI}",' + self.marker.read_text().removeprefix("{"))
        with self.assertRaises(CapsuleError):
            verify_arch_runtime(self.app)

    def test_arch_paths_are_bounded(self):
        for name in ("../os.py", "aiortc/../x.py", "/aiortc/x.py", "aiortc//x.py",
                     "aiortc/x.pth", "gi/__init__.py", "google_crc32c/../../x"):
            self.assertFalse(allowed_member(name), name)
        for name in ("aiortc/__init__.py", "google_crc32c-1.0.dist-info/licenses/LICENSE",
                     "google_crc32c.libs/libcrc32c.so.1"):
            self.assertTrue(allowed_member(name), name)
