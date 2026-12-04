"""Port of tests/integration/test_password_confirmation.py (7.14).

The five-minute expiry needs a controllable clock: `sign_in.rs`
`grants_confirm_for_operations_and_reauth_for_settings_for_five_minutes`.
"""

from tests.rust_fixture_support import OWNER, PASSWORD, RustApiTestCase

LOGIN = {"email": OWNER, "password": PASSWORD}
OPERATION = ("PATCH", "/api/accounts/cloud@rsalehin24.me/metadata",
             {"display_name": "Example", "notes": ""})
SETTING = ("POST", "/api/security/password", {"password": "x" * 20})


class PasswordConfirmationTests(RustApiTestCase):
    def send(self, request, client=None):
        method, path, body = request
        return (client or self.client).request(method, path, body)

    def test_operations_ask_for_the_password_and_settings_still_ask_for_the_code(self):
        self.client.sign_in()
        self.assert_error(self.send(OPERATION), 403, "password_confirmation_required")
        reply = self.client.post("/api/security/confirm", LOGIN)
        self.assertEqual(reply.json(), {"grant_seconds": 300})
        self.assertEqual(self.send(OPERATION).status, 200)
        self.assert_error(self.send(SETTING), 403, "recent_authentication_required")

    def test_wrong_password_grants_nothing(self):
        self.client.sign_in()
        reply = self.client.post("/api/security/confirm",
                                 {**LOGIN, "password": "wrong password value"})
        self.assert_error(reply, 401)
        self.assertEqual(self.send(OPERATION).status, 403)

    def test_confirmation_belongs_to_one_session(self):
        self.client.sign_in()
        self.assertEqual(self.client.post("/api/security/confirm", LOGIN).status, 200)
        other = self.fixture.client()
        other.sign_in()
        self.assert_error(self.send(OPERATION, other), 403, "password_confirmation_required")

    def test_full_reauthentication_also_unlocks_operations(self):
        self.client.sign_in()
        self.assertEqual(self.client.reauth().status, 200)
        self.assertEqual(self.send(OPERATION).status, 200)

    def test_confirmation_needs_a_session(self):
        self.assert_error(self.client.post("/api/security/confirm", LOGIN), 401)
