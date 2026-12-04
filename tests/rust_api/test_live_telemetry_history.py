"""Port of tests/integration/test_live_telemetry_history.py (7.14).

A stalled DNS lookup cannot be made through the fixture's file DNS; the work-slot and
slow-request behaviour is `http.rs` (`when_every_slot_is_taken...`,
`a_slow_body_does_not_hold_a_work_slot`) and the lookup deadlines `domain_http.rs`.
Relay sends go to the fixture's fake Brevo.
"""

from tests.rust_fixture_support import RustApiTestCase

EMAIL = "cloud@rsalehin24.me"
RELAY = {"host": "smtp-relay.brevo.com", "port": 587, "tls_mode": "starttls",
         "username": "fixture", "credential": "synthetic-private-key"}


class LiveTelemetryAndHistoryTests(RustApiTestCase):
    def test_session_inspection_is_authenticated(self):
        self.assert_error(self.client.get("/api/session"), 401)
        self.client.sign_in()
        reply = self.client.get("/api/session")
        self.assertEqual(reply.status, 200)
        self.assertTrue(reply.json()["authenticated"])

    def test_telemetry_requires_a_session_and_is_never_cached(self):
        self.assert_error(self.client.get("/api/telemetry"), 401)
        self.client.sign_in()
        for _ in range(5):
            reply = self.client.get("/api/telemetry")
            self.assertEqual(reply.status, 200)
            self.assertIn("no-store", reply.header("cache-control"))
            self.assertIn("memory_total_bytes", reply.json()["summary"])

    def save_relay(self):
        reply = self.client.post("/api/settings/relay", RELAY)
        self.assertEqual(reply.status, 200, reply.text)
        return reply.json()

    def sender_test(self, email):
        reply = self.client.post(f"/api/accounts/{email}/test-sender")
        self.assertEqual(reply.status, 200, reply.text)
        self.assertTrue(reply.json()["smtp_accepted"], reply.text)
        return reply.json()["test_id"]

    def test_mailbox_receipts_are_in_details_and_admin_history_excludes_other_senders(self):
        self.client.sign_in()
        self.assertEqual(self.client.reauth().status, 200)
        self.save_relay()
        cloud = self.sender_test(EMAIL)
        confirm = self.client.post(f"/api/relay-tests/{cloud}/confirm")
        self.assertEqual(confirm.json(), {"delivery_confirmed": True})
        admin = self.client.post("/api/settings/relay/test", {"mode": "delivery"})
        self.assertEqual(admin.status, 200, admin.text)
        settings = self.client.get("/api/settings/relay").json()
        self.assertEqual([test["id"] for test in settings["tests"]], [admin.json()["test_id"]])
        self.assertFalse(settings["otp_ready"])
        reply = self.client.get(f"/api/accounts/{EMAIL}")
        details = reply.json()
        self.assertEqual(details["outbound_readiness"], "confirmed")
        self.assertEqual(details["sender_history"][0]["id"], cloud)
        self.assertNotIn(RELAY["credential"], reply.text + str(settings))

    def test_resaving_the_relay_keeps_old_receipts_only_as_history(self):
        self.client.sign_in()
        self.assertEqual(self.client.reauth().status, 200)
        self.save_relay()
        first = self.sender_test(EMAIL)
        self.assertEqual(self.client.post(f"/api/relay-tests/{first}/confirm").status, 200)
        self.assertEqual(self.client.get(f"/api/accounts/{EMAIL}").json()["outbound_readiness"],
                         "confirmed")
        self.save_relay()
        details = self.client.get(f"/api/accounts/{EMAIL}").json()
        self.assertEqual(details["outbound_readiness"], "unverified")
        self.assertTrue(any(test["id"] == first and test["confirmed"]
                            for test in details["sender_history"]))
        self.assertEqual(details["current_relay_revision"], 2)
        self.assert_error(self.client.post(f"/api/relay-tests/{first}/confirm"), 409)
