"""The Rust dashboard over real HTTPS, black-box, for the old API suites' ports (7.14).

Each fixture starts `rust/target/debug/examples/ui_fixture` (the real router with seeded data,
a fake Brevo on 127.0.0.1:587 and fake DNS) and reads the sign-in material it writes. It runs
only inside `tools/rust_api_sandbox.sh`: no network, a private build directory, and
smtp-relay.brevo.com pointing at the fake, so nothing reaches Brevo or Cloudflare.
"""

import http.client
import json
import signal
import socket
import ssl
import subprocess
import time
import unittest
import uuid
from pathlib import Path

from tools.preview_code import code as totp_code

ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "rust/target/debug/examples/ui_fixture"
REPORT = ROOT / "build/ui-fixture.json"
PORT = 8765
HOST = f"localhost:{PORT}"
ORIGIN = f"https://{HOST}"
OWNER = "rsalehin24@gmail.com"
PASSWORD = "a long dashboard password"
MAILBOX_PASSWORD = "synthetic mailbox password"
PRIMARY = "rsalehin24.me"
STARTUP_SECONDS = 60
STEP_SECONDS = 30


class Reply:
    def __init__(self, status: int, headers: http.client.HTTPMessage, body: bytes):
        self.status, self.headers, self.body = status, headers, body

    @property
    def text(self) -> str:
        return self.body.decode("utf-8", "replace")

    def json(self):
        return json.loads(self.body)

    def header(self, name: str) -> str | None:
        return self.headers.get(name)

    def error(self) -> str:
        return self.json().get("error", "")


class Client:
    """One browser: its own source address (the server's per-client budgets), cookie and CSRF."""

    def __init__(self, fixture: RustFixture, source: str):
        self.fixture, self.source = fixture, source
        self.cookie: str | None = None
        self.csrf: str | None = None

    def request(self, method: str, path: str, body=None, headers=None) -> Reply:
        sent = self.default_headers(body is not None)
        for name, value in (headers or {}).items():
            sent = {key: kept for key, kept in sent.items() if key.lower() != name.lower()}
            if value is not None:
                sent[name] = value
        # Dicts and lists are JSON; bytes and generators (chunked) go as they are.
        payload = json.dumps(body).encode() if isinstance(body, (dict, list)) else body
        connection = http.client.HTTPSConnection(
            "localhost", PORT, context=self.fixture.tls, timeout=30, source_address=(self.source, 0)
        )
        try:
            connection.request(method, path, body=payload, headers=sent)
            response = connection.getresponse()
            return Reply(response.status, response.headers, response.read())
        finally:
            connection.close()

    def default_headers(self, has_body: bool) -> dict[str, str]:
        headers = {"Host": HOST, "Origin": ORIGIN}
        if has_body:
            headers["Content-Type"] = "application/json"
        if self.cookie:
            headers["Cookie"] = self.cookie
        if self.csrf:
            headers["X-CSRF-Token"] = self.csrf
        return headers

    def get(self, path: str, headers=None) -> Reply:
        return self.request("GET", path, headers=headers)

    def post(self, path: str, body=None, headers=None) -> Reply:
        return self.request("POST", path, {} if body is None else body, headers)

    def put(self, path: str, body) -> Reply:
        return self.request("PUT", path, body)

    def patch(self, path: str, body) -> Reply:
        return self.request("PATCH", path, body)

    def delete(self, path: str, body) -> Reply:
        return self.request("DELETE", path, body)

    def login(self, password: str = PASSWORD) -> Reply:
        return self.post("/api/login", {"email": OWNER, "password": password})

    def sign_in(self) -> Reply:
        """Password, then a recovery code (a TOTP step would need the next 30 s window)."""
        challenge = self.login().json()["challenge"]
        verified = self.post("/api/2fa/verify", {
            "challenge": challenge, "factor": "recovery", "code": self.fixture.recovery_code(),
        })
        assert verified.status == 200, verified.text
        self.adopt(verified)
        return verified

    def adopt(self, verified: Reply) -> None:
        self.cookie = verified.header("set-cookie").split(";", 1)[0]
        self.csrf = verified.json()["csrf"]

    def sign_out_locally(self) -> None:
        self.cookie = self.csrf = None

    def reauth(self) -> Reply:
        challenge = self.post("/api/security/reauth", {"email": OWNER, "password": PASSWORD})
        assert challenge.status == 200, challenge.text
        return self.post("/api/security/reauth/verify", {
            "challenge": challenge.json()["challenge"], "factor": "recovery",
            "code": self.fixture.recovery_code(),
        })

    def confirm(self) -> Reply:
        return self.post("/api/security/confirm", {"email": OWNER, "password": PASSWORD})

    def create_mailbox(self, email: str) -> Reply:
        return self.post("/api/accounts/create", {
            "request_id": str(uuid.uuid4()), "email": email, "password": MAILBOX_PASSWORD,
        })


class RustFixture:
    def __init__(self):
        REPORT.unlink(missing_ok=True)
        self.process = subprocess.Popen(
            [BINARY], cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE
        )
        self.report = self.wait_until_ready()
        self.codes = list(self.report["recovery_codes"])
        self.tls = ssl.create_default_context(cadata=self.report["certificate"])
        self.clients = 0

    def wait_until_ready(self) -> dict:
        deadline = time.monotonic() + STARTUP_SECONDS
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise RuntimeError(self.process.stderr.read().decode())
            if REPORT.is_file() and listening():
                return json.loads(REPORT.read_text())
            time.sleep(0.05)
        self.close()
        raise RuntimeError("ui_fixture did not start")

    def client(self) -> Client:
        """A client from its own loopback address, so budgets per client start fresh."""
        self.clients += 1
        return Client(self, f"127.0.0.{self.clients + 1}")

    def recovery_code(self) -> str:
        return self.codes.pop()

    def totp(self, secret: str | None = None, offset: int = 0) -> str:
        """The current code, waiting for a step after the one setup used."""
        while time.time() // STEP_SECONDS <= self.report["totp_used_step"]:
            time.sleep(0.5)
        step = int(time.time()) // STEP_SECONDS + offset
        return totp_code(secret or self.report["totp_secret"], step)

    def close(self) -> None:
        if self.process.poll() is None:
            self.process.send_signal(signal.SIGINT)
            try:
                self.process.wait(10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        self.process.stderr.close()


def listening() -> bool:
    try:
        socket.create_connection(("127.0.0.1", PORT), timeout=0.2).close()
    except OSError:
        return False
    return True


class RustApiTestCase(unittest.TestCase):
    """A fresh server per test: budgets, recovery codes and data start from the fixture."""

    def setUp(self):
        self.fixture = RustFixture()
        self.addCleanup(self.fixture.close)
        self.client = self.fixture.client()

    def assert_error(self, reply: Reply, status: int, error: str | None = None) -> None:
        self.assertEqual(reply.status, status, reply.text)
        self.assertEqual(reply.header("cache-control"), "no-store")
        if error is not None:
            self.assertEqual(reply.error(), error)
