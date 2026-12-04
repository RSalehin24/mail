# Rewrite state

Last updated: 2026-12-04.

**Resume instruction:** read this file, then the current stage in `PLAN-TREE.md`, and continue at "Next action". Do not re-derive decisions (`docs/archive/DECISIONS.md`, latest D-231).

**Standing rule (D-152):** always keep working; run testing in parallel subagents; stop only for an owner decision, when no approved work is left, or when the owner says stop.

## Where things stand
- **Server:** the VM is clean (D-145): no Docker, no Maddy, no dashboard, **mail is down**, no backup job runs. Offline restore point `~/mail-restore-point-20261201/` (0700, holds secrets).
- **Branches (D-189):** `main` on GitHub is the Rust rewrite (default branch); the old Python/Maddy `main` is archived as branch `archive/python-main` and tag `archive/python-final`. Work is committed on `rewrite/rust-server` (local commits approved, D-153); a push, when the owner approves it, sends the branch and fast-forwards `main` to it. Pushed up to `90a119e` on 2026-12-02.
- **Designs:** 00 to 04 and 06 to 09 and PLAN-TREE approved; 05 approved for R0 (later crate sets approved per stage); 10 is a working list.
- **R0 done:** workspace, `make rust-check`, static musl binary (3.18 MB), systemd unit (`systemd-analyze security` 1.4), deploy and rollback scripts with tests, `/api/health` test stub, harness with a real-Maddy baseline. A testing subagent found deploy-script and stub bugs; all are fixed with regression tests. Idle memory of the proof binary about 2 MB.
- **R1 done (2026-12-01), gate met:** unit and property tests, real `kill -9` test, quarantine and restore tests, `make rust-check` and the musl build pass.
  - `core` (addresses, secrets, hex), `store` (accounts, folders with rename and delete, messages, quarantine, admin tables, migration 2), `auth` (Argon2id), `web` (sealing keys, TOTP, first-run setup), `mailadmin bootstrap` and `quarantine`.
  - Two storage break-tests so far; the second found restore, lost-database and quarantine-overwrite defects, fixed with regression tests. The folder, password and setup code has a break-test running; verify and act on its report.
  - Nothing is imported (D-156). Engineering choices open to the owner: D-158 (new `web` crate, key file `<data>/keys`, setup JSON and QR checked in 7.3).

- **R2 and R3 built (2026-12-01):** inbound SMTP on 25 with sender checks, and IMAP on 993 (TLS, throttle, IDLE), both served by `mailadmin serve --config` (`rust/deploy/config.example.toml`). Crates: `smtp`, `imap`, `net`, `auth` added or grown. `imaptest` stress and checkpoint runs clean; corpus replay answers as 03 says. Independent break-tests after each group; findings fixed with regression tests. Nothing is deployed (the unit has not run under its sandbox).

- **R3 repeat done (2026-12-02):** own IMAP parser, encoder and framing (D-167, D-168); `imaptest`, 10 min fuzz of the three IMAP targets and a break-test clean after fixes (D-169).
- **R4 done (2026-12-02):** outbound queue in the store (migration 3, `queue/`), `queue` crate (retry schedule, RFC 3464 bounces), relay client and queue worker in `net`, submission on 587 (`[submission]`), forwarding rules (migration 4, D-175, D-177), `serve` wiring (`[relay]` plus the relay login in `secrets.toml`). Queue `kill -9` test 1,000 cycles clean (7 min 33 s) and a full-disk test on a user-namespace tmpfs. Three break-tests (outbound, submission, forwarding; D-172, D-176, D-178); findings fixed with regression tests (D-172, D-176). The old Maddy submission scenarios are covered by the session, submission, relay and worker tests.

- **R5 started (2026-12-03):** crates approved (D-190: axum, hyper, hyper-util, http-body-util, serde_json, instant-acme, rcgen, hyper-rustls; no cargo-vet). 7.2 built: `web::http` (request guard with the old codes, JSON errors with `request_id`, security headers, SPA fallback with ETag/304, HTTPS listener with per-client limits, header and body timeouts, graceful stop) and `[web] listen` in `serve`; break-test findings fixed (D-192). Owner answers D-191: qrcodegen for the TOTP QR, archive key in the key file, two scoped Cloudflare tokens, live ACME staging run approved. The UI is not embedded yet (7.13): client routes answer `503 frontend_unavailable`.

## Approved to run without asking again (D-153)
Stages R1, R2 (without the live real-sender test) and R3 (without real-client tests) with their listed crates and tools; local commits.

## Next action
1. R4 complete (2026-12-02): 6.6 sent through Brevo, SPF, DKIM and DMARC pass at Gmail (D-188).
2. R5 is approved (D-180, crates D-190, D-191): 7.2 done; 7.3 built and break-tested (D-193; emailed codes wait for 7.5; the Python `tests/integration` auth files run against the binary in 7.14). 7.4 mailbox routes built and break-tested (D-194, D-196; delete and restore with 7.10). 7.5 built (D-195 to D-199): relay saved sealed in the database, connection and delivery tests, receipt confirmation, history, Brevo quota (no API key kept, D-198), emailed sign-in codes; live delivery test arrived (D-197, D-198); break-test findings fixed. 7.6 forwarding routes built and break-tested (D-200 direct MX at cutover, no Worker sync; D-201, D-202). 7.7 domains built (D-203), break-test fixed (D-205). 7.9 monitors, alerts, `/api/telemetry` and `/api/diagnostics` built (D-204, D-206 rustix, D-207); break-test fixed (D-209). 7.11 boot address update built (D-208, not run live), break-test fixed (D-211). 7.10 deleted-mailbox archive built (D-210 restore by VM command, D-212), break-test fixed (D-213). 7.8 native backup built (D-214, D-215): engine break-tested and fixed, wired into `serve`, `/api/backups`, backup alert, `restore-backup`, format doc and Python reader; not run live (needs R2 key, backup password, owner approval). 7.8 wiring break-tested and fixed (D-218). 7.12 built (D-217) and reviewed (D-219): Domains tab, Domain select, CSRF header; lint, typecheck, reads and build pass, `make browser` moves to the Rust fixture in 7.13. 7.13 embedding built (D-220: `build.rs`, gzip copies, `--print-assets`, `make ui` before `make rust-musl`). Rust UI fixture built (D-221) with a fake Brevo in a no-network sandbox (D-222, D-223); `make browser` passes against the Rust router, with the Domains scenario and no CSP violation (D-224). 7.12 and 7.13 done; `make rust-musl` builds a 10.2 MB static binary whose `--print-assets` lists the six UI files (2026-12-04). A real-browser check is still owed (D-222). **UI redesign (D-225, D-226):** built (7b.2 to 7b.7 done 2026-12-04): MUI and Emotion removed, `make browser` passes on the new markup, review-subagent findings fixed, screenshots in `build/screens/`. Owner review (D-227): no further visual change; a top-bar domain switcher added (D-228). The owner called the UI final (D-230). 7.14 done (D-229): old API checks ported to `tests/rust_api/`, `make rust-api` passes 51 of 51; storage failures answer 500 (accepted, D-230). Domains moved to its own page with a sidebar link; `make preview` takes the fixed code `000000` (D-231). Next: 7.15 automatic subdomain DNS records (D-231) and 7.1 ACME code, both offline; their live runs need a Cloudflare DNS-edit token from the owner.
3. Not approved: 4.8 live real-sender test, 5.9 client matrix, R6 onwards, any deploy. Throttle stays as it is (D-165).

## How to check
- `make rust-check` (passes), `make ui` then `make rust-api` (ported old API checks, 51), `make ui` then `make rust-musl` (the release embeds `frontend/dist`).
- Queue crash test at gate strength: from `rust/`, `QUEUE_KILL_CYCLES=1000 cargo test -p mailadmin-store --test queue_kill` (about 8 min). `tests/queue_full.rs` needs user namespaces (`unshare -rm`).
- Opt-in, from `rust/`: `cargo test -p mailadmin --test harness -- --ignored` (corpus, needs public DNS) and `--test imaptest -- --ignored` (needs Docker).
- `imaptest` itself has panicked (`array.c` assertion) when started on a mailbox left by a forced-checkpoint run; server responses were consistent, the cause is not known (D-162). If it recurs without that, treat it as a possible server fault and capture with `IMAPTEST_RAWLOG`.
- Fuzzing: `sh rust/deploy/fuzz.sh TARGET [SECONDS]` with targets `smtp_session`, `inbound_message`, `dns_records`, `imap_message`, `imap_commands`, `imap_framing`.

## Known limits
- Full disk: `serve` keeps a 16 MiB `reserve` file that the store gives up to start, to delete mail or to change queue rows. Exercised for the queue on a full tmpfs (D-174); a disk too small for the reserve cannot shrink a full queue. It is not re-created until the next start. Backups (7.8) leave it out (only the database, `keys` and the files the database refers to are backed up; quarantine is not).
- Outbound: the sending-rate counts live in memory (a restart forgets them) and count messages, not recipients; a submitted message is held whole in memory (twice briefly); junk is not forwarded (D-176, D-177).
- Mail is not sent anywhere until a relay is saved in the dashboard (D-195; sealed in the database). `/etc/mailadmin/secrets.toml` must exist for the unit (may be empty); `[dns_update]` (7.11) needs `cloudflare_dns_token` in it.
- `mailadmin quarantine`, `bootstrap` and `restore-mailbox` need the server stopped; `restore-backup` writes into an empty directory (a leftover `.incoming/` is cleared), closes sign-in until `bootstrap` and must run as the data directory's owner (checked).
- Dashboard sign-in (7.3): emailed codes need a confirmed delivery test and the owner turning them on (7.5); `recovery_required` (set by an offline restore) closes sign-in but nothing sets it yet (7.8).
- Port 25 limits (open for the owner): two client addresses can still hold all 10 slots for up to 30 min at a time (limits 10 total, 5 per client are Maddy parity). 50 recipients per message is below the 100 that RFC 5321 asks a server to take; senders deliver the rest separately.
- Senders written as address literals (`<a@[192.0.2.1]>`) are refused by `smtp-proto`.
- SPF void-lookup limit (2) is not enforced (03 4.1).
- Large messages are checked one at a time; with slow DNS others wait, and a sender that gives up may send twice.
- Open SMTP connections are cut without `421` on shutdown.
- IMAP (break-test 2026-12-02, D-169): a sequence set of ~30,000 ranges costs about 2 s per 100,000 messages, and `HEADER.FIELDS` on a message with millions of header lines several seconds, both under the store lock; a multipart without boundary is described in the basic form; `ENVELOPE` keeps quotes of quoted local parts and flattens groups.
- IMAP: a command longer than 64 KiB outside literals ends the connection, which a very long UID list (about 10,000 numbers) reaches. `\Recent` is never set.
- IMAP: a stranger who fails 5 times against an account also delays the owner's next sign-in there (the approved per-account rule; owner decision pending). `STORE` and `COPY` commit message by message under the store lock, which may be slow for thousands at once on the VM disk (not measured there).
- For later stages (from break-testing): restoring an older database reuses UIDs under the same UIDVALIDITY, so the restore (7.8) must raise UIDVALIDITY; IMAP CREATE must drop a trailing `/` and cap folders per account (5.3); sign-in must check `accounts.status` and `recovery_required` (7.3); password hashing must not run while the store is held (R2/R5 wiring).
- `release-switch.sh` runs only `--version` before switching; `check-config` (02 section 9) arrives in R5.
- Creating mailboxes and setting passwords has no command or screen yet (R5, 7.4): until then only tests can create accounts, so a deployment would have no mailbox.
- Reserved mailbox names are recognised by `Address::is_reserved`; the create route (7.4) must refuse them.
- `mailadmin.service` runs `serve --config`, which now serves 25 and 993; it has not run under the unit's sandbox, and needs the secrets file the unit loads.
- The deploy health check watches PID and restart count only; probe `/api/health` once the real server exists.
- The Maddy baseline uses the repository's 0.9.5 test fixture, not the removed production config (`rust/harness/README.md`).
- Backup egress (D-218): every changed 4 MiB database chunk is uploaded again each day and counts against the 1 GB a month egress goal; measure on the first live runs before relying on it.
- Alerts (7.9): no alert mail goes until a relay is saved (D-204); the backup alert arrives with 7.8; the event counts live in the database (1 h kept), the last-round outcome in memory.
- Owner action open: change the old mailbox password anywhere it is still used (D-142).
- `make browser` needs `MAIL_ADMIN_CHROME=/usr/bin/google-chrome-stable` on this Linux workstation (the default is the macOS path). It runs only inside `tools/browser_sandbox.sh` (no network; the fixture refuses otherwise) and needs user namespaces. It is headless Chrome; a real-browser check is still to come (D-222).
- Forwarding destinations with `+` (or other characters outside letters, digits, `.`, `_`, `-`) are refused (D-201).
- HTTP: hyper's own protocol errors (bad request line, headers over 16 KiB or 64, conflicting lengths) answer a bare 400/431 without security headers or JSON (D-192). There is no catch-panic layer: a handler panic drops the connection (panics are denied by lint).
