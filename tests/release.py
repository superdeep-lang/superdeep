"""Exercise release checks on disposable copies, including rejected changes."""
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "bench"))
import release


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.bench = self.root / "bench"
        self.bench.mkdir()
        for filename in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(ROOT / filename, self.root / filename)
        for path in [ROOT / "bench/receipts.sha256", *(ROOT / "bench").glob("*results.json")]:
            shutil.copyfile(path, self.bench / path.name)
        release.package(self.root)
        release.receipts(self.root)
        self.record = next(self.bench.glob("*results.json"))

    def test_receipt_changes(self):
        self.record.write_bytes(self.record.read_bytes() + b" ")
        with self.assertRaisesRegex(SystemExit, self.record.name):
            release.receipts(self.root)

    def test_missing_extra_and_renamed(self):
        moved = self.root / "saved"
        self.record.rename(moved)
        with self.assertRaisesRegex(SystemExit, "inventory"):
            release.receipts(self.root)
        shutil.copyfile(moved, self.bench / "unexpected-results.json")
        with self.assertRaisesRegex(SystemExit, "inventory"):
            release.receipts(self.root)
        moved.rename(self.record)
        with self.assertRaisesRegex(SystemExit, "inventory"):
            release.receipts(self.root)

    def test_rewritten_manifest(self):
        (self.bench / "receipts.sha256").write_text("")
        with self.assertRaisesRegex(SystemExit, "manifest"):
            release.receipts(self.root)

    def test_versions(self):
        with self.assertRaisesRegex(SystemExit, "release tag"):
            release.package(self.root, tag="v0.1.0")
        for filename in ("Cargo.toml", "Cargo.lock"):
            path = self.root / filename
            data = path.read_text()
            path.write_text(data.replace(release.VERSION, "0.1.0"))
            with self.assertRaisesRegex(SystemExit, "version|locked package"):
                release.package(self.root)
            path.write_text(data)

    def test_license(self):
        path = self.root / "Cargo.toml"
        path.write_text(path.read_text().replace("Apache-2.0", "UNLICENSED"))
        with self.assertRaisesRegex(SystemExit, "Cargo.toml license"):
            release.package(self.root)

    def test_workflows(self):
        (self.root / ".github").mkdir()
        with self.assertRaisesRegex(SystemExit, "unexpected .github"):
            release.sources(self.root)


if __name__ == "__main__":
    unittest.main()
