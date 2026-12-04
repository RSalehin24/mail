"""Print the current sign-in code for `make preview` (synthetic TOTP secret, never a real one)."""

import base64
import hashlib
import hmac
import json
import struct
import time
from pathlib import Path

STEP_SECONDS = 30
DIGITS = 1_000_000


def code(secret: str, step: int) -> str:
    key = base64.b32decode(secret + "=" * (-len(secret) % 8))
    digest = hmac.new(key, struct.pack(">Q", step), hashlib.sha1).digest()
    offset = digest[-1] & 15
    value = struct.unpack(">I", digest[offset:offset + 4])[0] & 0x7FFFFFFF
    return f"{value % DIGITS:06d}"


def main() -> None:
    report = Path(__file__).resolve().parents[1] / "build/ui-fixture.json"
    fixture = json.loads(report.read_text())
    # The server refuses a code from the step setup already used.
    while int(time.time()) // STEP_SECONDS <= fixture["totp_used_step"]:
        time.sleep(0.5)
    step = int(time.time()) // STEP_SECONDS
    left = STEP_SECONDS - int(time.time()) % STEP_SECONDS
    print(f"{code(fixture['totp_secret'], step)}  (valid for {left} s)")


if __name__ == "__main__":
    main()
