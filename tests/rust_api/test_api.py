"""Ports of tests/integration/test_api.py and test_foundation.py (7.14)."""

from tests.rust_fixture_support import OWNER, PASSWORD, RustApiTestCase

BODY_LIMIT = 65536
CHUNK = 8192
WRONG_LOGIN = b'{"email":"rsalehin24@gmail.com","password":" wrong fixture password "}'


def chunks(content: bytes):
    for offset in range(0, len(content), CHUNK):
        yield content[offset:offset + CHUNK]


class ApiTests(RustApiTestCase):
    def test_public_liveness_has_no_inventory(self):
        reply = self.client.get("/api/status")
        self.assertEqual((reply.status, reply.body), (200, b'{"status":"ok"}'))

    def test_anonymous_and_password_only_routes_are_denied(self):
        for path in ("/api/accounts", "/api/diagnostics", "/api/settings/relay"):
            self.assert_error(self.client.get(path), 401, "authentication_required")
        login = self.client.login()
        self.assertEqual(login.status, 200)
        self.client.cookie = "__Host-mail_admin=" + login.json()["challenge"]
        self.assert_error(self.client.get("/api/accounts"), 401)

    def test_full_login_cookie_flags_and_logout(self):
        cookie = self.client.sign_in().header("set-cookie")
        for attribute in ("Secure", "HttpOnly", "SameSite=Strict", "Path=/"):
            self.assertIn(attribute, cookie)
        self.assertNotIn("Domain=", cookie)
        self.assertTrue(cookie.startswith("__Host-mail_admin="))
        self.assertEqual(self.client.get("/api/accounts").status, 200)
        self.assertEqual(self.client.post("/api/logout").status, 200)
        self.assert_error(self.client.get("/api/accounts"), 401)

    def test_host_origin_and_validation_errors_have_no_side_effects_or_secrets(self):
        self.client.sign_in()
        before = len(self.client.get("/api/accounts").json())
        hostile = self.client.get("/api/accounts", headers={"Host": "evil.example"})
        self.assert_error(hostile, 400, "invalid_host")
        foreign = self.client.post("/api/accounts/create", {"password": "sensitive fixture"},
                                   headers={"Origin": "https://evil.example"})
        self.assert_error(foreign, 403, "invalid_origin")
        invalid = self.client.post("/api/accounts/create", {"password": "sensitive fixture"})
        self.assert_error(invalid, 422)
        self.assertNotIn("sensitive fixture", invalid.text)
        self.assertEqual(len(self.client.get("/api/accounts").json()), before)

    def test_streamed_body_without_length_is_bounded_before_routing(self):
        reply = self.client.post("/api/login", chunks(b"x" * 70000))
        self.assert_error(reply, 413, "body_limit_exceeded")

    def test_exact_body_limit_cannot_be_bypassed_by_chunked_streaming(self):
        for size, status in ((BODY_LIMIT, 401), (BODY_LIMIT + 1, 413)):
            content = WRONG_LOGIN + b" " * (size - len(WRONG_LOGIN))
            self.assert_error(self.client.post("/api/login", chunks(content)), status)
            self.assert_error(self.client.post("/api/login", content), status)
        # Only the in-limit attempts reached the password check (15 per client).
        for _ in range(13):
            self.assertEqual(self.client.login(" wrong fixture password ").status, 401)
        self.assert_error(self.client.login(), 429, "rate_limited")

    def test_unknown_api_never_falls_back_to_frontend_html(self):
        for path in ("/api/unknown", "/api", "/api/"):
            self.assert_error(self.client.get(path), 404, "api_not_found")

    def test_security_headers_are_on_api_and_ui_replies(self):
        for path in ("/api/status", "/", "/mailboxes"):
            reply = self.client.get(path)
            self.assertEqual(reply.status, 200, path)
            self.assertIn("frame-ancestors 'none'", reply.header("content-security-policy"))
            self.assertEqual(reply.header("x-content-type-options"), "nosniff")
        self.assertIn("max-age=", self.client.get("/").header("strict-transport-security"))

    def test_owner_address_is_the_only_sign_in(self):
        reply = self.client.post("/api/login", {"email": "other@example.net", "password": PASSWORD})
        self.assert_error(reply, 401, "authentication_failed")
        self.assertEqual(self.client.post("/api/login", {"email": OWNER, "password": PASSWORD})
                         .status, 200)
