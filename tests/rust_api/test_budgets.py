"""Port of tests/integration/test_budgets.py (7.14).

Each client is its own loopback address, so the per-client (15) and total (30) budgets in
15 minutes are real peers. Setup used two attempts of the total. Surviving a restart and the
window's end need a controllable clock and a kept database: `sign_in.rs`
`one_client_gets_15_attempts_in_15_minutes` and the store's budget tests.
"""

from tests.rust_fixture_support import OWNER, PASSWORD, RustApiTestCase

WINDOW = 900


class AuthenticationBudgetApiTests(RustApiTestCase):
    def assert_limited(self, reply):
        self.assert_error(reply, 429, "rate_limited")
        # Counted from the window's first attempt; the attempts above take a few seconds.
        self.assertIn(int(reply.header("retry-after")), range(WINDOW - 60, WINDOW + 1))

    def test_peer_budget_shares_routes_and_ignores_forwarded_addresses(self):
        client = self.client
        client.sign_in()  # password and recovery code: two attempts
        routes = (
            ("/api/login", {"email": "other@example.net", "password": PASSWORD}, 401),
            ("/api/2fa/verify", {"challenge": "new", "factor": "totp", "code": "123456"}, 401),
            ("/api/security/reauth", {"email": OWNER, "password": PASSWORD}, 200),
        )
        for index in range(13):
            path, payload, status = routes[index % len(routes)]
            reply = client.post(path, payload, headers={
                "X-Forwarded-For": f"198.51.100.{index + 1}",
                "Forwarded": f"for=203.0.113.{index + 1}",
            })
            self.assertEqual(reply.status, status, (index, reply.text))
        self.assert_limited(client.login())
        self.assertEqual(self.fixture.client().login().status, 200)

    def test_thirty_attempts_share_real_peers_and_new_addresses_cannot_reset_them(self):
        for count in (10, 10, 8):
            client = self.fixture.client()
            for index in range(count):
                reply = client.post("/api/login", {
                    "email": f"unknown-{index}@example.net", "password": PASSWORD,
                })
                self.assertEqual(reply.status, 401, reply.text)
        self.assert_limited(self.fixture.client().login())
