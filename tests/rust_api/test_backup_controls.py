"""Port of tests/integration/test_backup_controls.py (7.14).

The relay-test history pagination over 125 inserted rows needs the database
(`relay_http.rs`, store tests); the same clamp is checked here on the fixture's 125 seeded
backup snapshots.
"""

import uuid

from tests.rust_fixture_support import RustApiTestCase

SEEDED_SNAPSHOTS = 125


class BackupApiTests(RustApiTestCase):
    def test_catalog_is_read_only_and_needs_a_session(self):
        self.assert_error(self.client.get("/api/backups"), 401)
        self.client.sign_in()
        self.assertEqual(self.client.get("/api/backups").status, 200)
        self.assertEqual(self.client.get("/api/backups?kind=operations").status, 200)
        self.assert_error(self.client.get("/api/backups?page_size=1000"), 400)

    def test_backing_up_and_restoring_are_not_dashboard_operations(self):
        self.client.sign_in()
        self.assertEqual(self.client.reauth().status, 200)
        body = {"request_id": str(uuid.uuid4()), "kind": "backup", "acknowledged": True}
        for method, path, payload in (
            ("POST", "/api/backups/operations", body),
            ("GET", f"/api/backups/operations/{uuid.uuid4()}", None),
            ("POST", "/api/backups", body),
        ):
            reply = self.client.request(method, path, payload)
            self.assertIn(reply.status, {404, 405}, path)

    def test_history_pages_clamp_to_the_last_one(self):
        self.client.sign_in()
        reply = self.client.get("/api/backups?page=99&page_size=10")
        self.assertEqual(reply.status, 200)
        page = reply.json()
        self.assertEqual((page["page"], page["total"], len(page["items"])),
                         (13, SEEDED_SNAPSHOTS, 5))
