# 06 Test strategy

Status: Approved (2026-12-01, D-148)

Principle: the Rust server is accepted by evidence, not by feeling. Three layers: (a) tests written with the code (unit, property, fuzz), (b) the existing Python suites re-pointed at the new server so the behaviour contract carries over, (c) a differential harness that feeds the same mail to Maddy and the new server and compares the results. Tests are never weakened or skipped (CLAUDE.md); a test that is wrong because behaviour changed on purpose is updated in the same change and logged as a D- entry.

## 1. What exists today (counted 2026-12-01)
| Suite | Size | Runs | Fate in the rewrite |
|---|---|---|---|
| `tests/unit` | 86 files, 448 test functions | `make unit` | Python logic tests: each is mapped in 00-INVENTORY to a Rust unit test (port), or dropped with the code it tested |
| `tests/integration` | 22 files, 94 test functions | `make integration` | The HTTP contract. **Reused unchanged** as black-box tests against the Rust API (6.2) |
| `tests/maddy` | 28 files, 82 test functions | `make maddy-integration` (real Maddy in Docker: a patched 0.9.5 fixture; 0.9.6 only in the production-image cases) | Scenario source: each scenario is re-expressed against the new server (6.3) |
| `tests/runtime` | 10 files | `make runtime-integration` | Hardening, secrets, crash and backup tests: ported to the systemd service (run under `systemd-run` with the same sandbox properties on the workstation, then once on the VM) |
| `tests/browser` and `tools/check_browser.mjs` | `make browser` | UI in real Chrome against a fixture backend | Kept; the fixture backend becomes the Rust binary in test mode (see 01-FRONTEND) |
| `frontend` unit and reads | `make reads`, `npm run test:*` | Kept as they are |

(The earlier "27 scenarios and 93 integration tests" in the status notes were counts from the day they were written; the counts above are current. The plan targets scenarios, not numbers. Production holds only 23 messages in 1 account, so the real-mail corpus is supplemented with synthetic and public-corpus messages.)

## 2. Layers for the Rust code
1. **2.1 Unit tests** in each crate: one function = one rule. Parsers have table-driven tests from the RFC examples (every ABNF production gets an accepting and a rejecting case).
2. **2.2 Property tests** (`proptest`, if approved in 05-DEPENDENCIES): round trips (parse then print then parse), "never panics on arbitrary bytes", index invariants (UIDs strictly increase, UIDVALIDITY stable, flag changes commute), queue invariants (a message is in exactly one state).
3. **2.3 Fuzzing** (`cargo-fuzz` with libFuzzer, nightly only on the workstation, not in production): targets for the SMTP command parser, IMAP command parser incl. literals, MIME parser, DKIM and SPF record parsers, HTTP request bodies, config loader. Seed corpus from the real mail we hold and from RFC examples; 30-minute run before each stage gate, findings become regression tests.
4. **2.4 Protocol conformance:** `imaptest` (Dovecot's tool) for IMAP, with the failing-test list tracked per command in `docs/plan/` as a table (pass, fail, wont-fix with reason). SMTP: `swaks` scripts plus a Python `smtplib` suite; a STARTTLS injection test; limits tests from 03-PROTOCOLS section 8. Tool installation needs owner approval (it is a new tool, CLAUDE.md).
5. **2.5 Static checks:** `cargo fmt --check`, `cargo clippy -- -D warnings` with the deny list from 07-SECURITY (`unsafe_code`, `unwrap_used`, `indexing_slicing`), `cargo deny`, `cargo audit`, `cargo test --locked`, wired into `make rust-check`.

## 3. Reusing the existing Python suites
### 3.1 The HTTP contract (integration suite)
`tests/integration` drives the API through an in-process ASGI app today. The plan keeps the files and adds a tiny adapter so the same tests can run against a real HTTP server (`MAIL_ADMIN_TEST_BASE_URL`), started with the Rust binary in `--test-mode` (temporary data dir, a fake clock, fake Cloudflare/Brevo endpoints). Tests that poke Python internals (monkeypatching modules) are listed in 00-INVENTORY and rewritten as Rust integration tests, one by one, with a mapping table kept in `docs/plan/` so nothing disappears silently.
The new server requires a CSRF token on state changes (D-155), which the old tests do not send: the test adapter reads it from the sign-in reply and adds the header, and dedicated tests prove a missing or wrong token is refused. This is a logged test change, not a weakened test.
### 3.2 The 28 real-Maddy modules
Each module has a scenario (create a mailbox, send through submission, deliver inbound, delete and restore, backup and restore, reload on config change, crash mid-mutation, ...). The plan: a table `scenario -> Rust test -> status`. Scenarios about Maddy internals (self-reload, imapsql schema upgrade, security upgrade of 0.9.5 databases) are dropped, with the reason; scenarios about behaviour (provisioning failures, submission with relay TLS and durable queue, direct deletion, restore, shared state ownership) are kept and run against the new binary in a Docker container exactly like today.
### 3.3 Runtime suite
Service hardening (dedicated user, only `CAP_NET_BIND_SERVICE`, `ProtectSystem=strict`, `systemd-analyze security` score, no files written outside `/var/lib/mailadmin`), backup consistency while the server runs, log retention, root-written files, secret key permissions, API crash recovery. Same checks, new image.

## 4. Real-client and real-world checks (manual, scripted where possible)
- Client matrix from 03-PROTOCOLS section 6: sign in, list folders, read, flag, move, delete, send, search, IDLE push, attachment download, large message, on each of Thunderbird, Apple Mail, Gmail app, K-9, Outlook. Result table committed after each run.
- Inbound from real senders on a test subdomain: Gmail, Outlook.com, Cloudflare Email Routing, a mailing list. Outbound through Brevo to Gmail and Outlook.com with the headers checked (SPF, DKIM, DMARC pass; mail-tester or similar score).
- TLS scan of 25, 587, 993, 443 (testssl.sh), open-relay probe, certificate chain and renewal rehearsal against the Let's Encrypt staging server.

## 5. Crash and load tests
1. **5.1 Crash safety:** a harness sends N messages while `kill -9` hits the server at random points (and also `systemctl kill -s KILL`, power-loss emulation with `dmsetup`-free approach: fsync-failure injection via a test filesystem wrapper in unit tests). Invariant: every message that got `250` is present after restart, exactly once; the queue resumes; the index matches the files. Run 1,000 kill cycles per gate.
2. **5.2 Disk full and read-only filesystem:** the server answers `452` and stays alive; no partial files remain.
3. **5.3 Load:** 50 concurrent SMTP connection attempts (the limit is 10 per listener; the rest must be refused cleanly) and 60 IMAP connections with mixed traffic on an e2-micro-sized sandbox (`systemd-run -p MemoryMax=256M -p CPUQuota=25%`); budgets: resident memory under 150 MiB at load (plus at most 64 MiB while a password hash runs, D-155), p95 delivery latency under 500 ms, no memory growth over a 2-hour soak (check RSS slope).
4. **5.4 Slow and hostile peers:** slow-loris, giant literals, pipelined garbage, half-open TLS, 10,000 recipients, deep MIME. The server must stay within the limits table and keep serving other clients.

## 6. Comparison harness: Maddy as an optional reference (D-156: matching it is not a requirement)
- A recorder script takes a corpus (synthetic cases in `rust/harness/corpus.py`: attachments, non-ASCII, huge headers, malformed MIME; DKIM-signed and SPF-fail cases are added in R2; the 23 real messages in the restore point are used only in local runs and are never committed) and replays each message to a Maddy container and to the new server on separate ports with the same envelope.
- It compares: SMTP reply codes (accept/reject parity), the stored message (identical bytes apart from the allowed headers: `Received`, `Authentication-Results`), IMAP FETCH results for the same sequence of commands (BODYSTRUCTURE and ENVELOPE are compared as parsed structures), flags, UID sequences.
- Differences are triaged: bug in ours, deliberate change (logged), or Maddy quirk (documented). The harness is a diagnostic aid, not a gate (D-156).
- The reference Maddy runs in a container on the workstation only (the VM no longer has Maddy, D-145); the production data for import tests is the offline restore point `~/mail-restore-point-20261201/`.

## 7. Gates per stage (matches 09-ROADMAP)
| Stage | Required evidence |
|---|---|
| R0 | `make rust-check` green on an empty workspace, harness skeleton runs against Maddy only |
| R1 | Storage unit and property tests, `kill -9` crash tests, quarantine and restore tests |
| R2 | SMTP conformance table, fuzz 30 min clean, the harness corpus accepted or refused as 03-PROTOCOLS says (differences from Maddy are information, not failures) |
| R3 | `imaptest` table with no unexpected failure, client matrix passes (run with the owner before R6; not part of the R3 approval, D-153), IMAP fuzz clean |
| R4 | Submission and queue tests, crash tests (5.1) pass 1,000 cycles, real send/receive through Brevo to a test address |
| R5 | `tests/integration` passes against the Rust API, browser suite passes, ACME against staging, restore of a backup |
| R6 | Loopback dry start on the VM: tunnelled client checks, native backup and scratch restore |
| R7 | Acceptance in 08 section 5 with the owner present: real senders, the five clients, backups, monitors |

## 7b. How tests are run during the work (owner rule, D-152)
Testing runs in parallel subagents while implementation continues: for each finished node or group of nodes, one subagent runs the checks and tries to break the new behaviour (edge cases, hostile input, crash points), separately from the author of the code. Subagents do not commit, touch the VM, add dependencies or tools, or weaken a test; their findings are verified before they are acted on.

## 8. What the tests will not prove
Deliverability reputation at third-party providers, behaviour of client versions released after the test, and an attacker we did not model. These are covered by the acceptance run in 08 section 5, the security checklist in 07-SECURITY and an explicit residual-risk note in the cutover approval request.
