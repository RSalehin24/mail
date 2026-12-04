"""Port of tests/integration/test_authorization_matrix.py (7.14).

The old `DELETE /api/accounts/{email}` and `/api/settings/relay/reveal` are not Rust routes
(deletion is `/api/recovery/delete`, D-210; the relay credential is never revealed, D-195);
their places in the matrix are taken by the Rust routes that do that work. Expired sessions and
grant expiry need a controllable clock: `rust/crates/web/tests/sign_in.rs`.
"""

import uuid

from tests.rust_fixture_support import MAILBOX_PASSWORD, OWNER, PASSWORD, RustApiTestCase

EMAIL = "cloud@rsalehin24.me"


def protected_requests():
    create = {"request_id": str(uuid.uuid4()), "email": "fixture@rsalehin24.me",
              "password": MAILBOX_PASSWORD}
    delete = {"request_id": str(uuid.uuid4()), "email": EMAIL, "confirmation": EMAIL,
              "acknowledged": True, "retention": "7_days", "policy_revision": 1,
              "permanent": False}
    return (
        ("GET", "/api/accounts", None), ("GET", "/api/diagnostics", None),
        ("GET", "/api/telemetry", None), ("GET", "/api/session", None),
        ("GET", "/api/settings/relay", None), ("GET", "/api/settings/relay/quota", None),
        ("GET", "/api/backups", None), ("GET", "/api/domains", None),
        ("GET", "/api/forwarding", None), ("GET", "/api/recovery/policy", None),
        ("POST", "/api/accounts/create", create),
        ("POST", f"/api/accounts/{EMAIL}/password",
         {"request_id": str(uuid.uuid4()), "password": MAILBOX_PASSWORD}),
        ("PATCH", f"/api/accounts/{EMAIL}/metadata", {"display_name": "Example", "notes": ""}),
        ("POST", "/api/recovery/delete", delete),
        ("POST", "/api/settings/relay/test", {"mode": "delivery"}),
        ("POST", "/api/security/password", {"password": "x" * 20}),
        ("GET", f"/api/accounts/{EMAIL}", None),
    )


class AuthorizationMatrixTests(RustApiTestCase):
    def assert_protected_routes_denied(self, client):
        for method, path, body in protected_requests():
            reply = client.request(method, path, body)
            self.assert_error(reply, 401, "authentication_required")

    def test_invalid_sessions_deny_all_protected_routes(self):
        before = len(self.signed_in().get("/api/accounts").json())
        anonymous = self.fixture.client()
        password_only = self.fixture.client()
        password_only.cookie = "__Host-mail_admin=" + password_only.login().json()["challenge"]
        revoked = self.signed_in()
        self.assertEqual(revoked.post("/api/logout").status, 200)
        for client in (anonymous, password_only, revoked):
            self.assert_protected_routes_denied(client)
        self.assertEqual(len(self.signed_in().get("/api/accounts").json()), before)

    def signed_in(self):
        client = self.fixture.client()
        client.sign_in()
        return client

    def test_invalid_host_origin_csrf_and_type_cannot_mutate_with_a_valid_cookie(self):
        self.client.sign_in()
        before = len(self.client.get("/api/accounts").json())
        payload = protected_requests()[10][2]
        for name, value, expected in (
            ("Host", "evil.example", (400, "invalid_host")),
            ("Host", "localhost:8765.evil.example", (400, "invalid_host")),
            ("Origin", None, (403, "invalid_origin")),
            ("Origin", "null", (403, "invalid_origin")),
            ("Origin", "https://evil.example", (403, "invalid_origin")),
            ("Content-Type", "application/x-www-form-urlencoded", (415, "json_required")),
            ("X-CSRF-Token", None, (403, "invalid_csrf_token")),
            ("X-CSRF-Token", "0" * 64, (403, "invalid_csrf_token")),
        ):
            with self.subTest(header=name, value=value):
                reply = self.client.post("/api/accounts/create", payload, headers={name: value})
                self.assert_error(reply, *expected)
        self.assertEqual(len(self.client.get("/api/accounts").json()), before)

    def test_master_password_bounds_and_exact_unicode_spaces_survive_real_hashing(self):
        self.client.sign_in()
        self.assertEqual(self.client.reauth().status, 200)
        for value in ("", "x" * 15, "x" * 1025, "é" * 512 + " "):
            reply = self.client.post("/api/security/password", {"password": value})
            self.assertIn(reply.status, {400, 422}, reply.text)
        self.assertEqual(self.client.get("/api/accounts").status, 200)
        accepted = " " + "é" * 511 + " "
        self.assertEqual(len(accepted.encode()), 1024)
        reply = self.client.post("/api/security/password", {"password": accepted})
        self.assertEqual(reply.status, 200, reply.text)
        self.assert_error(self.client.get("/api/accounts"), 401)
        for value, expected in ((accepted, 200), (accepted.strip(), 401), (PASSWORD, 401)):
            reply = self.fixture.client().login(value)
            self.assertEqual(reply.status, expected)

    def test_reauthentication_binds_session_purpose_without_extending_session(self):
        original = self.client.sign_in().header("set-cookie")
        reauth = self.client.post("/api/security/reauth", {"email": OWNER, "password": PASSWORD})
        self.assertEqual(reauth.status, 200)
        code = self.fixture.recovery_code()
        factor = {"challenge": reauth.json()["challenge"], "factor": "recovery", "code": code}
        self.assert_error(self.client.post("/api/2fa/verify", factor), 401)
        other = self.signed_in()
        self.assert_error(other.post("/api/security/reauth/verify", factor), 401)
        reply = self.client.post("/api/security/reauth/verify", factor)
        self.assertEqual(reply.status, 200, reply.text)
        self.assertEqual(reply.json(), {"grant_seconds": 300})
        self.assertIsNone(reply.header("set-cookie"))
        self.assertIn("Max-Age=43200", original)
