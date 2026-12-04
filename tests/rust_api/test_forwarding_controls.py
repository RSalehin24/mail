"""Port of tests/integration/test_forwarding_controls.py (7.14).

Rust asks for a password confirmation (not a full re-authentication) for forwarding changes
(`forwarding_http.rs` `changes_need_a_confirmation_and_reading_a_session`).
"""

from tests.rust_fixture_support import RustApiTestCase

EMAIL = "mail@rsalehin24.me"


class ForwardingApiTests(RustApiTestCase):
    def rule(self, revision):
        return {"email": EMAIL, "destination": "recipient@example.com", "enabled": True,
                "revision": revision}

    def test_rules_require_authentication_a_grant_and_strict_fields(self):
        self.assert_error(self.client.get("/api/forwarding"), 401)
        self.client.sign_in()
        listing = self.client.get("/api/forwarding").json()
        value = self.rule(listing["revision"])
        self.assert_error(self.client.put("/api/forwarding", value), 403)
        self.assertEqual(self.client.confirm().status, 200)
        reply = self.client.put("/api/forwarding", value)
        self.assertEqual(reply.status, 200, reply.text)
        self.assertTrue(reply.json()["rules"][0]["keep_local"])
        self.assert_error(self.client.put("/api/forwarding", {**value, "enabled": "true"}), 422)
        retry = self.client.post("/api/forwarding/retry", {"email": EMAIL, "acknowledged": False})
        self.assert_error(retry, 400)
        removed = self.client.post("/api/forwarding/remove",
                                   {"email": EMAIL, "revision": reply.json()["revision"]})
        self.assertEqual(removed.status, 200, removed.text)
        self.assertEqual(removed.json()["rules"], [])

    def test_verification_needs_a_grant_and_only_a_saved_destination(self):
        self.client.sign_in()
        body = {"email": EMAIL}
        self.assert_error(self.client.post("/api/forwarding/verify", body), 403)
        self.assertEqual(self.client.confirm().status, 200)
        self.assertEqual(self.client.put("/api/forwarding", self.rule(0)).status, 200)
        reply = self.client.post("/api/forwarding/verify", body)
        self.assertEqual(reply.status, 200, reply.text)
        unrelated = {**body, "destination": "unrelated@example.com"}
        self.assert_error(self.client.post("/api/forwarding/verify", unrelated), 422)

    def test_local_verification_needs_a_grant_and_an_existing_mailbox(self):
        body = {"email": EMAIL}
        self.assert_error(self.client.post("/api/forwarding/verify-local", body), 401)
        self.client.sign_in()
        self.assert_error(self.client.post("/api/forwarding/verify-local", body), 403)
        self.assertEqual(self.client.confirm().status, 200)
        reply = self.client.post("/api/forwarding/verify-local", body)
        self.assertEqual(reply.status, 200, reply.text)
        other = {**body, "destination": "other@example.com"}
        self.assert_error(self.client.post("/api/forwarding/verify-local", other), 422)
        missing = {"email": "missing@rsalehin24.me"}
        self.assert_error(self.client.post("/api/forwarding/verify-local", missing), 404)
