"""Replays the corpus against a real Maddy fixture container and records the baseline.

Workstation only (D-145: no Maddy on the server). Reuses the repository's real-Maddy test
fixture, so Docker and the fixture image are required.
Run from the repository root: `.venv/bin/python rust/harness/maddy_baseline.py OUTPUT.json`.
"""

import json
import os
import sys
from pathlib import Path

HARNESS = Path(__file__).resolve().parent
sys.path[:0] = [str(HARNESS), str(HARNESS.parents[1])]

from corpus import KNOWN_RECIPIENT  # noqa: E402 -- the path is set just above.
from replay import replay  # noqa: E402

from tests.helper_support import MAILBOX_PASSWORD  # noqa: E402
from tests.maddy_support import RealMaddyFixture  # noqa: E402


def create_mailbox(fixture: RealMaddyFixture) -> None:
    """Creates login and storage for the known recipient with the Maddy command line."""
    maddy = ("exec", "-i", fixture.identifier, "/bin/maddy", "-config", "/data/maddy.conf")
    passwords = f"{MAILBOX_PASSWORD}\n{MAILBOX_PASSWORD}\n"
    fixture.command((*maddy, "creds", "create", KNOWN_RECIPIENT), payload=passwords)
    fixture.command((*maddy, "imap-acct", "create", KNOWN_RECIPIENT))


def record_baseline() -> dict:
    """Starts Maddy, creates the one known mailbox and replays the corpus to port 25."""
    fixture = RealMaddyFixture()
    try:
        # `launch`, not `start`: `start` adds a helper that only works inside the test container.
        fixture.launch()
        create_mailbox(fixture)
        return replay("127.0.0.1", fixture.smtp_port)
    finally:
        try:
            _return_data_ownership(fixture)
        finally:
            fixture.close()


def _return_data_ownership(fixture: RealMaddyFixture) -> None:
    """Maddy runs as root in the container; give its files back so the fixture can delete them.

    The configuration and TLS files are read-only mounts owned by us already, so they are skipped.
    """
    if fixture.identifier:
        script = (
            'for path in /data/*; do case "$path" in /data/maddy.conf|/data/tls) ;; '
            '*) chown -R "$1" "$path" ;; esac; done'
        )
        owner = f"{os.getuid()}:{os.getgid()}"
        fixture.command(("exec", fixture.identifier, "/bin/sh", "-c", script, "sh", owner))


def main(arguments: list[str]) -> int:
    if len(arguments) != 1:
        print("usage: maddy_baseline.py OUTPUT.json", file=sys.stderr)
        return 2
    results = record_baseline()
    Path(arguments[0]).write_text(json.dumps(results, indent=2, sort_keys=True) + "\n")
    print(f"recorded {len(results)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
