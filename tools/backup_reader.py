"""Independent reader for the native backup format, version 1 (docs/plan/BACKUP-FORMAT.md).

Reads a copy of the bucket from a local directory (one file per object key) and restores a
snapshot, without the server's code. Usage:

    python3 tools/backup_reader.py BUCKET_DIR PASSWORD_FILE TARGET_DIR [SNAPSHOT]
"""

from __future__ import annotations

import hashlib
import hmac
import json
import os
import sys
import time
from pathlib import Path, PurePosixPath
from typing import Any

from argon2.low_level import Type, hash_secret_raw
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

FORMAT = 1
COSTS = {"memory_kib": 65536, "passes": 3, "lanes": 1}
NONCE_BYTES = 12
CHECK = b"mailadmin-backup"


class BackupError(Exception):
    """The backup cannot be read: wrong password, damage, or another format."""


class Vault:
    def __init__(self, sealing: bytes, naming: bytes) -> None:
        self._aead = AESGCM(sealing)
        self._naming = naming

    @classmethod
    def open(cls, password: str, config: dict[str, Any]) -> Vault:
        costs = {key: config.get(key) for key in COSTS}
        if config.get("format") != FORMAT or costs != COSTS:
            raise BackupError("unsupported config")
        keys = hash_secret_raw(
            password.encode(), bytes.fromhex(config["salt"]), time_cost=COSTS["passes"],
            memory_cost=COSTS["memory_kib"], parallelism=COSTS["lanes"], hash_len=64,
            type=Type.ID, version=19,
        )
        vault = cls(keys[:32], keys[32:])
        if vault.open_sealed(bytes.fromhex(config["check"]), "config") != CHECK:
            raise BackupError("wrong password")
        return vault

    def open_sealed(self, sealed: bytes, context: str) -> bytes:
        try:
            return self._aead.decrypt(sealed[:NONCE_BYTES], sealed[NONCE_BYTES:], context.encode())
        except Exception as error:
            raise BackupError(f"cannot open {context}") from error

    def chunk(self, sealed: bytes, chunk_id: str) -> bytes:
        plain = self.open_sealed(sealed, chunk_id)
        expected = hmac.new(self._naming, plain, hashlib.sha256).hexdigest()
        if not hmac.compare_digest(expected, chunk_id):
            raise BackupError(f"chunk {chunk_id} does not match its id")
        return plain


DAY_SECONDS = 86_400


def newest(bucket: Path, now: int | None = None) -> str:
    """The newest snapshot not dated more than a day ahead, the rule the Rust engine uses."""
    limit = (int(time.time()) if now is None else now) + DAY_SECONDS
    names = (path.name for path in (bucket / "snapshots").iterdir())
    ids = [name for name in names if len(name) == 12 and name.isdigit() and int(name) <= limit]
    if not ids:
        raise BackupError("no snapshot")
    return max(ids)


def restore(
    bucket: Path, password: str, target: Path, snapshot: str | None = None
) -> dict[str, Any]:
    vault = Vault.open(password, json.loads((bucket / "config").read_bytes()))
    snapshot = snapshot or newest(bucket)
    key = f"snapshots/{snapshot}"
    manifest: dict[str, Any] = json.loads(vault.open_sealed((bucket / key).read_bytes(), key))
    if manifest.get("format") != FORMAT or manifest.get("id") != snapshot:
        raise BackupError("unexpected manifest")
    for entry in manifest["files"]:
        relative = PurePosixPath(entry["path"])
        if relative.is_absolute() or any(part in ("", ".", "..") for part in relative.parts):
            raise BackupError(f"unsafe path {entry['path']}")
        data = b"".join(
            vault.chunk((bucket / "data" / chunk_id).read_bytes(), chunk_id)
            for chunk_id in entry["chunks"]
        )
        if len(data) != entry["size"]:
            raise BackupError(f"{entry['path']} has the wrong size")
        path = target.joinpath(*relative.parts)
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(descriptor, "wb") as output:
            output.write(data)
    return manifest


def main(arguments: list[str]) -> int:
    if len(arguments) not in (3, 4):
        print(__doc__, file=sys.stderr)
        return 2
    bucket, password_file, target = (Path(value) for value in arguments[:3])
    password = password_file.read_text(encoding="utf-8").rstrip("\n")
    snapshot = arguments[3] if len(arguments) == 4 else None
    manifest = restore(bucket, password, target, snapshot)
    print(f"restored snapshot {manifest['id']}: {len(manifest['files'])} files")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
