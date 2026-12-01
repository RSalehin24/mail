"""Replays the corpus to an SMTP server and records every reply code per command."""

import json
import smtplib
import sys
from pathlib import Path

from corpus import Case, build_corpus

TIMEOUT_SECONDS = 20


def _first_token(text: bytes) -> str:
    words = text.decode("utf-8", "replace").split()
    return words[0] if words else ""


def replay_case(host: str, port: int, case: Case) -> dict:
    """Sends one message and returns the replies as {step: [code, enhanced-status]}."""
    outcome: dict[str, list] = {}
    with smtplib.SMTP(host, port, timeout=TIMEOUT_SECONDS) as smtp:
        smtp.ehlo("harness.example.net")
        code, text = smtp.mail(case.sender)
        outcome["mail"] = [code, _first_token(text)]
        accepted = []
        outcome["rcpt"] = []
        for recipient in case.recipients:
            code, text = smtp.rcpt(recipient)
            outcome["rcpt"].append([code, _first_token(text)])
            if code in (250, 251):
                accepted.append(recipient)
        if accepted:
            code, text = smtp.data(case.raw)
            outcome["data"] = [code, _first_token(text)]
        smtp.rset()
    return outcome


def replay(host: str, port: int) -> dict:
    """Replays the whole corpus; a connection error is recorded, not raised."""
    results = {}
    for case in build_corpus():
        try:
            results[case.name] = replay_case(host, port, case)
        except (OSError, smtplib.SMTPException) as error:
            results[case.name] = {"error": type(error).__name__}
    return results


def main(arguments: list[str]) -> int:
    if len(arguments) != 3:
        print("usage: replay.py HOST PORT OUTPUT.json", file=sys.stderr)
        return 2
    results = replay(arguments[0], int(arguments[1]))
    Path(arguments[2]).write_text(json.dumps(results, indent=2, sort_keys=True) + "\n")
    print(f"replayed {len(results)} cases to {arguments[0]}:{arguments[1]}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
