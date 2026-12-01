"""Deterministic synthetic mail corpus for the Maddy-versus-Rust comparison harness.

Only synthetic content: no production mail is read. Each case has an envelope and a raw
message; `expect` documents the intended class of outcome and is not used for scoring
(scoring compares two servers with each other, see compare.py).
"""

import base64
import hashlib
from dataclasses import dataclass

PRIMARY_DOMAIN = "rsalehin24.me"
KNOWN_RECIPIENT = f"mail@{PRIMARY_DOMAIN}"
UNKNOWN_RECIPIENT = f"nobody@{PRIMARY_DOMAIN}"
SENDER = "sender@example.net"
NO_MX_SENDER = "sender@no-mx.example.invalid"
DATE = "Tue, 01 Dec 2026 10:00:00 +0000"
LARGE_BODY_BYTES = 1024 * 1024
ATTACHMENT_BYTES = 10 * 1024
PLAIN_TEXT = "Content-Type: text/plain; charset=utf-8"


@dataclass(frozen=True)
class Case:
    """One message to replay: envelope, raw bytes and the intended outcome class."""

    name: str
    sender: str
    recipients: tuple[str, ...]
    raw: bytes
    expect: str


def _message(subject: str, body: str, extra: tuple[str, ...] = (PLAIN_TEXT,)) -> bytes:
    digest = hashlib.sha256(subject.encode()).hexdigest()[:16]
    headers = (
        f"From: {SENDER}",
        f"To: {KNOWN_RECIPIENT}",
        f"Subject: {subject}",
        f"Date: {DATE}",
        f"Message-ID: <{digest}@example.net>",
        "MIME-Version: 1.0",
        *extra,
    )
    return ("\r\n".join(headers) + "\r\n\r\n" + body + "\r\n").encode()


def _without_header(raw: bytes, name: str) -> bytes:
    lines = raw.split(b"\r\n")
    return b"\r\n".join(line for line in lines if not line.startswith(name.encode() + b":"))


def _multipart(subtype: str, parts: tuple[str, ...]) -> bytes:
    boundary = f"{subtype}-boundary"
    body = "".join(f"--{boundary}\r\n{part}\r\n" for part in parts) + f"--{boundary}--"
    content_type = f'Content-Type: multipart/{subtype}; boundary="{boundary}"'
    return _message(f"multipart {subtype}", body, (content_type,))


def _alternative() -> bytes:
    return _multipart(
        "alternative",
        (f"{PLAIN_TEXT}\r\n\r\nplain part", "Content-Type: text/html\r\n\r\n<p>html part</p>"),
    )


def _attachment() -> bytes:
    data = bytes(range(256)) * (ATTACHMENT_BYTES // 256)
    encoded = base64.encodebytes(data).decode().strip().replace("\n", "\r\n")
    attachment = (
        "Content-Type: application/octet-stream\r\n"
        "Content-Transfer-Encoding: base64\r\n"
        'Content-Disposition: attachment; filename="data.bin"\r\n\r\n' + encoded
    )
    return _multipart("mixed", (f"{PLAIN_TEXT}\r\n\r\nsee attachment", attachment))


def _broken_boundary() -> bytes:
    body = "--never-closed\r\nContent-Type: text/plain\r\n\r\ntruncated part"
    content_type = 'Content-Type: multipart/mixed; boundary="never-closed"'
    return _message("broken mime", body, (content_type,))


def _many_received() -> bytes:
    hops = "".join(
        f"Received: from hop{n}.example.net by relay{n}.example.net; {DATE}\r\n" for n in range(30)
    )
    return hops.encode() + _message("many received hops", "body")


def _content_cases() -> list[tuple[str, bytes]]:
    large = ("x" * 76 + "\r\n") * (LARGE_BODY_BYTES // 78)
    quoted = (PLAIN_TEXT, "Content-Transfer-Encoding: quoted-printable")
    folded = "X-Long: " + "\r\n ".join(["y" * 70] * 14)
    return [
        ("plain-ascii", _message("plain ascii", "hello")),
        ("utf8-body", _message("utf8 body", "caf=C3=A9 =E6=97=A5", quoted)),
        ("rfc2047-subject", _message("=?UTF-8?B?w6l0w6kg5pel?=", "encoded subject")),
        ("multipart-alternative", _alternative()),
        ("attachment-base64", _attachment()),
        ("large-body-1mib", _message("large body", large)),
        ("missing-message-id", _without_header(_message("no id", "body"), "Message-ID")),
        ("missing-date", _without_header(_message("no date", "body"), "Date")),
        ("long-header-folded", _message("long header", "body", (PLAIN_TEXT, folded))),
        ("many-received", _many_received()),
        ("leading-dot-lines", _message("dots", ".one\r\n..two\r\n.")),
    ]


def _envelope_cases() -> list[Case]:
    known = (KNOWN_RECIPIENT,)
    plain = _message("envelope case", "x")
    return [
        Case("unknown-recipient", SENDER, (UNKNOWN_RECIPIENT,), plain, "reject-at-rcpt"),
        Case("mixed-recipients", SENDER, (KNOWN_RECIPIENT, UNKNOWN_RECIPIENT), plain, "partial"),
        Case("null-sender-bounce", "", known, plain, "accept"),
        Case("sender-without-mx", NO_MX_SENDER, known, plain, "accept-quarantine"),
        Case("plus-tag", SENDER, (f"mail+tag@{PRIMARY_DOMAIN}",), plain, "accept"),
        Case("uppercase-domain", SENDER, (f"mail@{PRIMARY_DOMAIN.upper()}",), plain, "accept"),
    ]


def build_corpus() -> list[Case]:
    """Returns the full corpus in a fixed order.

    The broken-MIME case stays last: Maddy answers it with 554 and then reports "database is
    locked" for every later delivery, which would hide the behaviour of the cases after it.
    """
    known = (KNOWN_RECIPIENT,)
    content = [Case(name, SENDER, known, raw, "accept") for name, raw in _content_cases()]
    poisonous = Case("broken-mime-boundary", SENDER, known, _broken_boundary(), "accept")
    return [*content, *_envelope_cases(), poisonous]
