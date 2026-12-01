"""Tests the corpus, replay and compare tools against a scripted local SMTP server."""

import socketserver
import threading
import unittest

from compare import differences
from corpus import KNOWN_RECIPIENT, build_corpus
from replay import replay, replay_case


class ScriptedSmtp(socketserver.StreamRequestHandler):
    """Accepts the known recipient only and records what each session sent."""

    def reply(self, line: str) -> None:
        self.wfile.write((line + "\r\n").encode())

    def handle(self) -> None:
        self.reply("220 scripted")
        while line := self.rfile.readline():
            verb = line.split(None, 1)[0].upper()
            if verb == b"DATA":
                self.receive_data()
            elif verb == b"RCPT" and KNOWN_RECIPIENT.encode() not in line.lower():
                self.reply("550 5.1.1 no such user")
            elif verb == b"QUIT":
                self.reply("221 bye")
                return
            else:
                if verb == b"MAIL":
                    self.server.senders.append(line.strip())
                self.reply("250 2.0.0 ok")

    def receive_data(self) -> None:
        self.reply("354 go ahead")
        body = []
        while (line := self.rfile.readline()) not in (b".\r\n", b""):
            body.append(line.removeprefix(b"."))
        self.server.bodies.append(b"".join(body))
        self.reply("250 2.0.0 stored")


class Server(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self) -> None:
        super().__init__(("127.0.0.1", 0), ScriptedSmtp)
        self.senders: list[bytes] = []
        self.bodies: list[bytes] = []


class HarnessTests(unittest.TestCase):
    def setUp(self) -> None:
        self.server = Server()
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.host, self.port = self.server.server_address

    def case(self, name: str):
        return next(case for case in build_corpus() if case.name == name)

    def test_corpus_is_deterministic_with_unique_names(self) -> None:
        first, second = build_corpus(), build_corpus()
        self.assertEqual(first, second)
        self.assertEqual(len({case.name for case in first}), len(first))

    def test_the_case_that_locks_maddy_is_replayed_last(self) -> None:
        self.assertEqual(build_corpus()[-1].name, "broken-mime-boundary")

    def test_message_bytes_arrive_unchanged(self) -> None:
        for name in ("plain-ascii", "leading-dot-lines", "large-body-1mib"):
            with self.subTest(name):
                case = self.case(name)
                self.assertEqual(replay_case(self.host, self.port, case)["data"], [250, "2.0.0"])
                self.assertEqual(self.server.bodies[-1], case.raw)

    def test_rejected_recipient_is_recorded_without_data(self) -> None:
        outcome = replay_case(self.host, self.port, self.case("unknown-recipient"))
        self.assertEqual(outcome["rcpt"], [[550, "5.1.1"]])
        self.assertNotIn("data", outcome)

    def test_null_sender_is_sent_as_empty_reverse_path(self) -> None:
        replay_case(self.host, self.port, self.case("null-sender-bounce"))
        self.assertTrue(self.server.senders[-1].lower().startswith(b"mail from:<>"))

    def test_same_server_twice_has_no_differences(self) -> None:
        first = replay(self.host, self.port)
        self.assertEqual(differences(first, replay(self.host, self.port)), [])

    def test_differences_are_reported(self) -> None:
        reference = {"a": {"data": [250, "2.0.0"]}, "b": {}}
        candidate = {"a": {"data": [550, "5.7.1"]}, "c": {}}
        self.assertEqual(len(differences(reference, candidate)), 3)

    def test_unreachable_server_is_recorded_not_raised(self) -> None:
        closed = Server()
        port = closed.server_address[1]
        closed.server_close()
        results = replay("127.0.0.1", port)
        self.assertEqual(set(map(str, results.values())), {"{'error': 'ConnectionRefusedError'}"})


if __name__ == "__main__":
    unittest.main()
