import shutil
import sqlite3
import tempfile
import unittest
from pathlib import Path

from tools.backup_reader import BackupError, restore

ROOT = Path(__file__).resolve().parents[2]
BUCKET = ROOT / "rust/crates/backup/tests/data/bucket-v1"
PASSWORD = "fixture password for tests only"


class BackupReaderTests(unittest.TestCase):
    """The checked-in bucket the Rust engine wrote, read without the server's code."""

    def test_the_fixture_restores_with_its_mail_and_key_file(self):
        with tempfile.TemporaryDirectory() as target:
            manifest = restore(BUCKET, PASSWORD, Path(target))
            self.assertEqual(manifest["id"], "001796342400")
            self.assertEqual((Path(target) / "keys").read_bytes(), bytes([7]) * 64)
            database = sqlite3.connect(Path(target) / "mailadmin.db")
            (file,) = database.execute("SELECT file FROM messages").fetchone()
            database.close()
            body = (Path(target) / "mail" / file).read_bytes()
            self.assertEqual(body, b"Subject: kept\r\n\r\nbody\r\n")

    def test_a_snapshot_dated_more_than_a_day_ahead_is_skipped(self):
        with tempfile.TemporaryDirectory() as copy, tempfile.TemporaryDirectory() as target:
            bucket = Path(copy) / "bucket"
            shutil.copytree(BUCKET, bucket)
            (bucket / "snapshots/999999999999").write_bytes(b"junk")
            self.assertEqual(restore(bucket, PASSWORD, Path(target))["id"], "001796342400")

    def test_a_wrong_password_is_refused(self):
        with tempfile.TemporaryDirectory() as target:
            with self.assertRaises(BackupError):
                restore(BUCKET, "wrong password", Path(target))


if __name__ == "__main__":
    unittest.main()
