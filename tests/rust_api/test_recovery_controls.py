"""Port of tests/integration/test_recovery_controls.py (7.14).

The fixture replaces the protected list with 14 synthetic addresses, so the protected case
deletes `protected00@`. Paging over 125 deleted records needs the database
(`recovery_http.rs`); the clamp is checked here on one record.
"""

import uuid

from tests.rust_fixture_support import RustApiTestCase

EMAIL = "cloud@rsalehin24.me"
PROTECTED = "protected00@rsalehin24.me"


class RecoveryControlApiTests(RustApiTestCase):
    def policy(self):
        return self.client.get("/api/recovery/policy").json()["policy"]

    def deletion(self, **changes):
        return {"request_id": str(uuid.uuid4()), "email": EMAIL, "confirmation": EMAIL,
                "acknowledged": True, "retention": "7_days",
                "policy_revision": self.revision, "permanent": False, **changes}

    def ready(self):
        self.client.sign_in()
        self.revision = self.policy()["revision"]
        self.assertEqual(self.client.reauth().status, 200)

    def delete(self, body):
        return self.client.post("/api/recovery/delete", body)

    def test_session_and_recent_authentication_protect_every_recovery_mutation(self):
        self.revision = 1
        self.assert_error(self.delete(self.deletion()), 401)
        self.assert_error(self.client.get("/api/recovery/policy"), 401)
        self.client.sign_in()
        self.revision = self.policy()["revision"]
        self.assert_error(self.delete(self.deletion()), 403)
        self.assertEqual(self.client.reauth().status, 200)
        body = self.deletion()
        reply = self.delete(body)
        self.assertEqual(reply.status, 200, reply.text)
        self.assertEqual(reply.json()["state"], "complete")
        self.assertEqual(self.delete(body).json(), reply.json())
        emails = {row["email"] for row in self.client.get("/api/accounts").json()}
        self.assertNotIn(EMAIL, emails)

    def test_policy_rejects_protected_permanent_and_stale_settings(self):
        self.ready()
        for changes, expected in (
            ({"permanent": True}, 403),
            ({"policy_revision": 999}, 409),
            ({"confirmation": "wrong@rsalehin24.me"}, 400),
            ({"acknowledged": False}, 400),
            ({"retention": "365_days"}, 400),
        ):
            with self.subTest(changes=changes):
                self.assert_error(self.delete(self.deletion(**changes)), expected)
        self.assertEqual(self.client.create_mailbox(PROTECTED).status, 200)
        protected = self.deletion(email=PROTECTED, confirmation=PROTECTED)
        self.assert_error(self.delete(protected), 403, "protected_recipient")
        updated = {**self.policy(), "protected": {}}
        refused = self.client.put("/api/recovery/policy",
                                  {"policy": updated, "acknowledged": False})
        self.assert_error(refused, 400)
        reply = self.client.put("/api/recovery/policy", {"policy": updated, "acknowledged": True})
        self.assertEqual(reply.status, 200, reply.text)
        self.assertEqual(reply.json()["policy"]["revision"], self.revision + 1)
        self.revision += 1
        accepted = self.delete(self.deletion(email=PROTECTED, confirmation=PROTECTED))
        self.assertEqual(accepted.status, 200, accepted.text)

    def test_duplicate_delete_cannot_change_address_or_retention(self):
        self.ready()
        payload = self.deletion()
        self.assertEqual(self.delete(payload).status, 200)
        self.assert_error(self.delete({**payload, "retention": "forever"}), 409,
                          "request_id_conflict")
        self.assert_error(self.delete({**payload, "confirmation": "wrong@rsalehin24.me"}), 400)

    def test_dont_retain_is_refused_even_when_the_policy_allows_permanent_deletion(self):
        # D-212: permanent deletion (`none` or `permanent: true`) is always refused, as in
        # production; the old test expected the policy flag to allow it.
        self.ready()
        self.assert_error(self.delete(self.deletion(retention="none")), 403,
                          "permanent_deletion_disabled")
        policy = {**self.policy(), "permanent_deletion_enabled": True}
        reply = self.client.put("/api/recovery/policy", {"policy": policy, "acknowledged": True})
        self.assertEqual(reply.status, 200, reply.text)
        self.revision = reply.json()["policy"]["revision"]
        for changes in ({"retention": "none"}, {"permanent": True}):
            self.assert_error(self.delete(self.deletion(**changes)), 403,
                              "permanent_deletion_disabled")
        self.assertIn(EMAIL, {row["email"] for row in self.client.get("/api/accounts").json()})

    def test_deleted_mailbox_pages_clamp(self):
        self.ready()
        self.assertEqual(self.delete(self.deletion()).status, 200)
        reply = self.client.get("/api/recovery/mailboxes?page=99&page_size=10")
        self.assertEqual(reply.status, 200)
        page = reply.json()
        self.assertEqual((page["page"], page["total"], len(page["mailboxes"])), (1, 1, 1))
