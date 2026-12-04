"""Ports of tests/integration/test_relay_readiness.py and test_email_auth_settings.py (7.14).

Sends go to the fixture's fake Brevo (inside the no-network sandbox). What the fake received,
a relay that refuses the sender and the offline restore are checked by `relay_http.rs`,
`live_relay_desk.rs` and `recovery_http.rs`.
"""

from tests.rust_fixture_support import RustApiTestCase

RELAY = {"host": "smtp-relay.brevo.com", "port": 587, "tls_mode": "starttls",
         "username": "synthetic", "credential": "fixture-secret"}
FIRST, SECOND = "first@rsalehin24.me", "second@rsalehin24.me"
DELIVERY_TESTS_PER_CLIENT = 3


class RelayReadinessApiTests(RustApiTestCase):
    def setUp(self):
        super().setUp()
        self.client.sign_in()
        self.assertEqual(self.client.reauth().status, 200)
        self.assertEqual(self.client.post("/api/settings/relay", RELAY).status, 200)

    def delivery(self, route):
        # A sender test takes an empty body (as the UI sends); the fixed test names its mode.
        body = {"mode": "delivery"} if route.endswith("/relay/test") else {}
        reply = self.client.post(route, body)
        self.assertEqual(reply.status, 200, reply.text)
        result = reply.json()
        self.assertTrue(result["smtp_accepted"], reply.text)
        self.assertFalse(result["delivery_confirmed"])
        return result["test_id"]

    def confirm(self, identifier):
        reply = self.client.post(f"/api/relay-tests/{identifier}/confirm")
        self.assertEqual(reply.status, 200, reply.text)
        self.assertEqual(reply.json(), {"delivery_confirmed": True})

    def rows(self):
        return {row["email"]: row for row in self.client.get("/api/accounts").json()}

    def otp_ready(self):
        return self.client.get("/api/settings/relay").json()["otp_ready"]

    def test_each_sender_needs_its_own_receipt(self):
        for email in (FIRST, SECOND):
            self.assertEqual(self.client.create_mailbox(email).status, 200)
        self.assertTrue(all(row["outbound_readiness"] == "unverified"
                            for row in self.rows().values()))
        identifier = self.delivery(f"/api/accounts/{FIRST}/test-sender")
        self.assertEqual(self.rows()[FIRST]["outbound_readiness"], "awaiting receipt")
        self.confirm(identifier)
        rows = self.rows()
        self.assertEqual(rows[FIRST]["outbound_readiness"], "confirmed")
        self.assertEqual(rows[SECOND]["outbound_readiness"], "unverified")
        self.assertFalse(self.otp_ready())
        relay = self.client.get("/api/diagnostics").json()["relay"]
        self.assertEqual(relay["state"], "configured_unverified")
        self.confirm(self.delivery("/api/settings/relay/test"))
        self.assertTrue(self.otp_ready())
        self.assertEqual(self.rows()[SECOND]["outbound_readiness"], "unverified")

    def test_saved_credential_revision_revokes_all_previous_receipts(self):
        self.assertEqual(self.client.create_mailbox(FIRST).status, 200)
        sender = self.delivery(f"/api/accounts/{FIRST}/test-sender")
        fixed = self.delivery("/api/settings/relay/test")
        self.confirm(sender)
        self.confirm(fixed)
        self.assertTrue(self.otp_ready())
        replaced = self.client.post("/api/settings/relay",
                                    {**RELAY, "credential": "replacement-fixture-secret"})
        self.assertEqual(replaced.status, 200)
        self.assertFalse(replaced.json()["otp_ready"])
        self.assertEqual(self.rows()[FIRST]["outbound_readiness"], "unverified")
        for identifier in (sender, fixed):
            self.assert_error(self.client.post(f"/api/relay-tests/{identifier}/confirm"), 409)

    def test_polling_sends_nothing_and_excess_explicit_sends_are_limited(self):
        for _ in range(5):
            for route in ("/api/status", "/api/settings/relay", "/api/settings/relay/quota",
                          "/api/diagnostics", "/api/accounts",
                          "/api/relay-tests?sender=mail@rsalehin24.me"):
                self.assertEqual(self.client.get(route).status, 200, route)
        self.assertEqual(self.client.get("/api/settings/relay").json()["tests"], [])
        for _ in range(DELIVERY_TESTS_PER_CLIENT):
            self.delivery("/api/settings/relay/test")
        denied = self.client.post("/api/settings/relay/test", {"mode": "delivery"})
        self.assert_error(denied, 429, "rate_limited")
        self.assertEqual(denied.header("retry-after"), "900")
        tests = self.client.get("/api/settings/relay").json()["tests"]
        self.assertEqual(len(tests), DELIVERY_TESTS_PER_CLIENT)
        self.assertNotIn(RELAY["credential"], str(tests))

    def test_email_codes_need_a_grant_and_a_confirmed_delivery(self):
        path = "/api/security/email-authentication"
        self.assert_error(self.fixture.client().get(path), 401)
        self.assertEqual(self.client.get(path).status, 200)
        fresh = self.fixture.client()
        fresh.sign_in()
        self.assert_error(fresh.put(path, {"enabled": True}), 403)
        self.assert_error(self.client.put(path, {"enabled": True}), 409)
        self.confirm(self.delivery("/api/settings/relay/test"))
        reply = self.client.put(path, {"enabled": True})
        self.assertEqual(reply.status, 200, reply.text)
        self.assertTrue(reply.json()["available"])
        self.assert_error(self.client.put(path, {"enabled": "true"}), 422)
        self.assertFalse(self.client.put(path, {"enabled": False}).json()["enabled"])
