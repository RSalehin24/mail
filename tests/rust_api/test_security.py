"""Port of tests/integration/test_security.py (7.14).

The replacement's expiry, the exact replay watermark rows and a failed password write need a
clock or the database: `sign_in.rs` (`a_new_totp_secret_is_proved_by_its_own_session...`,
`a_new_password_needs_reauth_and_ends_every_session`) and the store's transaction tests.
"""

import time

from tests.rust_fixture_support import OWNER, PASSWORD, RustApiTestCase
from tools.preview_code import STEP_SECONDS
from tools.preview_code import code as totp_code

RECOVERY_CODES = 5


class SecurityApiTests(RustApiTestCase):
    def test_replacement_requires_password_and_an_existing_factor(self):
        self.client.sign_in()
        self.assert_error(self.client.post("/api/security/totp"), 403,
                          "recent_authentication_required")
        wrong = self.client.post("/api/security/reauth",
                                 {"email": OWNER, "password": " wrong password for replacement "})
        self.assert_error(wrong, 401)
        password_only = self.client.post("/api/security/reauth",
                                         {"email": OWNER, "password": PASSWORD})
        self.assertEqual(password_only.status, 200)
        self.assert_error(self.client.post("/api/security/totp"), 403)
        self.assertEqual(self.client.reauth().status, 200)
        reply = self.client.post("/api/security/totp")
        self.assertEqual(reply.status, 200, reply.text)
        self.assertNotEqual(reply.json()["secret"], self.fixture.report["totp_secret"])

    def test_wrong_replacement_code_preserves_the_active_factor(self):
        self.client.sign_in()
        self.assertEqual(self.client.reauth().status, 200)
        secret = self.client.post("/api/security/totp").json()["secret"]
        step = self.current_step()
        valid = {totp_code(secret, step + offset) for offset in (-1, 0, 1)}
        wrong = next(f"{value:06d}" for value in range(4) if f"{value:06d}" not in valid)
        self.assert_error(self.client.post("/api/security/totp", {"code": wrong}), 401)
        fresh = self.fixture.client()
        challenge = fresh.login().json()["challenge"]
        reply = fresh.post("/api/2fa/verify", {"challenge": challenge, "factor": "totp",
                                               "code": self.fixture.totp()})
        self.assertEqual(reply.status, 200, reply.text)

    def current_step(self):
        return int(time.time()) // STEP_SECONDS

    def test_replacement_revokes_old_sessions_and_recovery_codes(self):
        old = self.fixture.client()
        old.sign_in()
        self.client.sign_in()
        self.assertEqual(self.client.reauth().status, 200)
        pending = self.fixture.client().login().json()["challenge"]
        unused = self.fixture.codes[0]
        secret = self.client.post("/api/security/totp").json()["secret"]
        self.fixture.totp()  # past the step setup used, so the new code is not a replay
        reply = self.client.post("/api/security/totp",
                                 {"code": totp_code(secret, self.current_step())})
        self.assertEqual(reply.status, 200, reply.text)
        codes = reply.json()["recovery_codes"]
        self.assertEqual(len(codes), RECOVERY_CODES)
        self.assertNotIn(unused, codes)
        for client in (old, self.client):
            self.assert_error(client.get("/api/accounts"), 401)
        stale = self.fixture.client().post("/api/2fa/verify", {
            "challenge": pending, "factor": "recovery", "code": unused})
        self.assert_error(stale, 401)
        retry = self.fixture.client()
        challenge = retry.login().json()["challenge"]
        self.assert_error(retry.post("/api/2fa/verify", {
            "challenge": challenge, "factor": "recovery", "code": unused}), 401)
        self.assertEqual(retry.post("/api/2fa/verify", {
            "challenge": challenge, "factor": "recovery", "code": codes[0]}).status, 200)

    def test_password_change_invalidates_pending_state_and_allows_fresh_login(self):
        self.client.sign_in()
        self.assertEqual(self.client.reauth().status, 200)
        pending = self.fixture.client().login().json()["challenge"]
        password = " replacement password with exact spaces "
        reply = self.client.post("/api/security/password", {"password": password})
        self.assertEqual(reply.status, 200, reply.text)
        self.assert_error(self.client.get("/api/accounts"), 401)
        code = self.fixture.recovery_code()
        stale = self.fixture.client().post("/api/2fa/verify", {
            "challenge": pending, "factor": "recovery", "code": code})
        self.assert_error(stale, 401)
        fresh = self.fixture.client()
        challenge = fresh.login(password).json()["challenge"]
        # Recovery codes survive a password change.
        verified = fresh.post("/api/2fa/verify",
                              {"challenge": challenge, "factor": "recovery", "code": code})
        self.assertEqual(verified.status, 200, verified.text)
        fresh.adopt(verified)
        self.assertEqual(fresh.get("/api/accounts").status, 200)
