"""Ports of tests/integration/test_mailbox_validation.py and test_submission_config.py (7.14).

`DELETE /api/accounts/{email}` is not a Rust route: deletion and its disabled-permanent rule
are `/api/recovery/delete` (test_recovery_controls). The submission password sync to Maddy is
gone (the Rust submission service reads the sealed relay itself, D-195).
"""

import uuid

from tests.protocol_support import INVALID_ADDRESSES, INVALID_PASSWORDS
from tests.rust_fixture_support import MAILBOX_PASSWORD, RustApiTestCase

EMAIL = "details@rsalehin24.me"


class MailboxValidationApiTests(RustApiTestCase):
    def test_http_boundary_rejects_bad_addresses_passwords_and_fields_before_storing(self):
        self.client.sign_in()
        before = self.client.get("/api/accounts").json()
        base = {"request_id": str(uuid.uuid4()), "email": "valid@rsalehin24.me",
                "password": MAILBOX_PASSWORD}
        payloads = [{**base, "email": value} for value in INVALID_ADDRESSES]
        payloads += [{**base, "password": value} for value in INVALID_PASSWORDS]
        payloads += [{**base, "command": "id"}, {**base, "container": "maddy"},
                     {**base, "path": "/etc/shadow"}]
        for index, payload in enumerate(payloads):
            with self.subTest(index=index, payload=payload.get("email")):
                reply = self.client.post("/api/accounts/create", payload)
                self.assertIn(reply.status, {400, 404, 422}, reply.text)
                self.assertEqual(reply.header("cache-control"), "no-store")
                self.assertNotIn(MAILBOX_PASSWORD, reply.text)
        self.assertEqual(self.client.get("/api/accounts").json(), before)

    def test_email_codes_are_unavailable_until_turned_on(self):
        challenge = self.client.login().json()["challenge"]
        reply = self.client.post("/api/2fa/send-otp", {"challenge": challenge, "purpose": "login"})
        self.assert_error(reply, 403)
        reply = self.client.post("/api/2fa/verify",
                                 {"challenge": challenge, "factor": "email", "code": "123456"})
        self.assertIn(reply.status, {401, 403}, reply.text)
        self.assertIsNone(reply.header("set-cookie"))

    def test_mailbox_details_need_a_confirmation_and_persist(self):
        self.client.sign_in()
        self.assertEqual(self.client.create_mailbox(EMAIL).status, 200)
        payload = {"display_name": "Operations", "notes": "Account owner"}
        path = f"/api/accounts/{EMAIL}/metadata"
        self.assert_error(self.client.patch(path, payload), 403, "password_confirmation_required")
        self.assertEqual(self.client.confirm().status, 200)
        reply = self.client.patch(path, payload)
        self.assertEqual(reply.status, 200, reply.text)
        self.assertEqual(reply.json()["display_name"], "Operations")
        rows = {row["email"]: row for row in self.client.get("/api/accounts").json()}
        self.assertEqual(rows[EMAIL]["display_name"], "Operations")

    def test_detail_route_is_authenticated_and_returns_identity_and_metadata(self):
        self.assert_error(self.client.get(f"/api/accounts/{EMAIL}"), 401)
        self.client.sign_in()
        self.assertEqual(self.client.get(f"/api/accounts/{EMAIL}").status, 404)
        self.assertEqual(self.client.create_mailbox(EMAIL).status, 200)
        reply = self.client.get(f"/api/accounts/{EMAIL}")
        self.assertEqual(reply.status, 200)
        details = reply.json()
        self.assertEqual(details["email"], EMAIL)
        self.assertTrue(details["credentials_present"])
        self.assertNotIn("password", details)
        self.assertNotIn(MAILBOX_PASSWORD, reply.text)
        self.assertEqual(details["sender_tests"], [])

    def test_icon_files_have_their_type_and_missing_assets_are_404(self):
        reply = self.client.get("/favicon.svg")
        self.assertEqual(reply.status, 200)
        self.assertIn("image/svg+xml", reply.header("content-type"))
        self.assertTrue(reply.text.lstrip().startswith("<svg"))
        self.assertEqual(self.client.get("/missing.png").status, 404)
        reply = self.client.get("/mailboxes/details%40rsalehin24.me/configuration")
        self.assertEqual(reply.status, 200)
        self.assertIn("text/html", reply.header("content-type"))

    def test_client_configuration_uses_only_mailbox_credentials(self):
        self.client.sign_in()
        email = "submission@rsalehin24.me"
        self.assertEqual(self.client.create_mailbox(email).status, 200)
        reply = self.client.get(f"/api/accounts/{email}/config")
        self.assertEqual(reply.status, 200)
        value = reply.json()
        self.assertEqual(value["incoming"]["port"], 993)
        # The host is the configured hostname (the fixture's test default).
        self.assertEqual(value["outgoing"], {
            "host": value["incoming"]["host"], "port": 587, "security": "STARTTLS",
            "username": email, "password": "Use the same mailbox password as IMAP."})
        self.assertNotIn("brevo", reply.text.lower())
