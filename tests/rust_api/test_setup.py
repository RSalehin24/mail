"""Port of tests/integration/test_setup.py (7.14).

The fixture finishes setup at start (the token never leaves the process), so the half-setup,
wrong-code, expired-token and racing cases stay with the Rust tests that own a fresh server:
`auth_http.rs` (closed schemas, half setups) and `sign_in.rs` (racing answers, closed setup).
"""

from tests.rust_fixture_support import RustApiTestCase
from tools.preview_code import code as totp_code


class SetupApiTests(RustApiTestCase):
    def test_closed_setup_refuses_every_token(self):
        self.assert_error(self.client.post("/api/setup", {}), 422)
        for token in ("wrong", ""):
            self.assert_error(self.client.post("/api/setup", {"token": token}), 403)

    def test_setup_totp_step_cannot_be_reused_to_issue_a_login_session(self):
        report = self.fixture.report
        used = totp_code(report["totp_secret"], report["totp_used_step"])
        self.assert_rejected(used)
        fresh = self.fixture.totp()
        self.assertEqual(self.verify(fresh).status, 200)
        self.assertEqual(self.client.get("/api/accounts").status, 200)
        self.assert_rejected(fresh)

    def verify(self, code):
        self.client.sign_out_locally()
        challenge = self.client.login().json()["challenge"]
        reply = self.client.post("/api/2fa/verify",
                                 {"challenge": challenge, "factor": "totp", "code": code})
        if reply.status == 200:
            self.client.adopt(reply)
        return reply

    def assert_rejected(self, code):
        reply = self.verify(code)
        self.assert_error(reply, 401, "authentication_failed")
        self.assertIsNone(reply.header("set-cookie"))
        self.assert_error(self.client.get("/api/accounts"), 401)
