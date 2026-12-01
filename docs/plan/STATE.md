# Rewrite state

Last updated: 2026-12-01.

**Resume instruction:** read this file, then the current stage in `PLAN-TREE.md`, and continue at "Next action". Do not re-derive decisions (`docs/archive/DECISIONS.md`, latest D-167).

**Standing rule (D-152):** always keep working; run testing in parallel subagents; stop only for an owner decision, when no approved work is left, or when the owner says stop.

## Where things stand
- **Server:** the VM is clean (D-145): no Docker, no Maddy, no dashboard, **mail is down**, no backup job runs. Offline restore point `~/mail-restore-point-20261201/` (0700, holds secrets).
- **Branch:** `rewrite/rust-server`, local commits only, nothing pushed (D-153).
- **Designs:** 00 to 04 and 06 to 09 and PLAN-TREE approved; 05 approved for R0 (later crate sets approved per stage); 10 is a working list.
- **R0 done:** workspace, `make rust-check`, static musl binary (3.18 MB), systemd unit (`systemd-analyze security` 1.4), deploy and rollback scripts with tests, `/api/health` test stub, harness with a real-Maddy baseline. A testing subagent found deploy-script and stub bugs; all are fixed with regression tests. Idle memory of the proof binary about 2 MB.
- **R1 done (2026-12-01), gate met:** unit and property tests, real `kill -9` test, quarantine and restore tests, `make rust-check` and the musl build pass.
  - `core` (addresses, secrets, hex), `store` (accounts, folders with rename and delete, messages, quarantine, admin tables, migration 2), `auth` (Argon2id), `web` (sealing keys, TOTP, first-run setup), `mailadmin bootstrap` and `quarantine`.
  - Two storage break-tests so far; the second found restore, lost-database and quarantine-overwrite defects, fixed with regression tests. The folder, password and setup code has a break-test running; verify and act on its report.
  - Nothing is imported (D-156). Engineering choices open to the owner: D-158 (new `web` crate, key file `<data>/keys`, setup JSON and QR checked in 7.3).

- **R2 and R3 built (2026-12-01):** inbound SMTP on 25 with sender checks, and IMAP on 993 (TLS, throttle, IDLE), both served by `mailadmin serve --config` (`rust/deploy/config.example.toml`). Crates: `smtp`, `imap`, `net`, `auth` added or grown. `imaptest` stress and checkpoint runs clean; corpus replay answers as 03 says. Independent break-tests after each group; findings fixed with regression tests. Nothing is deployed (the unit has not run under its sandbox).

## Approved to run without asking again (D-153)
Stages R1, R2 (without the live real-sender test) and R3 (without real-client tests) with their listed crates and tools; local commits.

## Next action
1. Replace the IMAP library with our own parser, encoder and framing (D-163, D-167); repeat the R3 tests (unit, break-test, fuzz, `imaptest`). `make rust-check` is red at `cargo audit` until `chrono` is gone.
   - Not started in code (stopped 2026-12-01 on the owner's request); the sources have been read.
   - First record what the current library sends (replies of `crates/imap/src/tests.rs`, `FETCH` output for the fuzz seed messages), then compare the new encoder byte for byte; compare accept/reject of old and new command parsing while both are present.
   - Shape: own command and response types and parser in `crates/imap`; `Scanner` takes over framing from `imap-next` (it must also ask for the `+` continuation and answer an oversized `APPEND`); strict base64 in `core` (R4 AUTH needs it too); dates with `time`.
   - `imap_framing` fuzz target compares against the library and needs a replacement oracle; log that in DECISIONS. Keeping `imap-codec` only inside `rust/fuzz` as a test oracle would leave `chrono` in that lockfile: ask the owner first.
2. R4 (D-164): submission, queue, relay, bounces, forwarding, crash tests, with `mail-builder` and `webpki-roots`. No live send (6.6 not approved).
3. Not approved: 4.8 live real-sender test, 5.9 client matrix, 6.6, R5 onwards, any deploy. Throttle stays as it is (D-165); no interim mailbox command (D-166).

## How to check
- `make rust-check` (fails only at `cargo audit` until 2a is decided), `make rust-musl`.
- Opt-in, from `rust/`: `cargo test -p mailadmin --test harness -- --ignored` (corpus, needs public DNS) and `--test imaptest -- --ignored` (needs Docker).
- `imaptest` itself has panicked (`array.c` assertion) when started on a mailbox left by a forced-checkpoint run; server responses were consistent, the cause is not known (D-162). If it recurs without that, treat it as a possible server fault and capture with `IMAPTEST_RAWLOG`.
- Fuzzing: `sh rust/deploy/fuzz.sh TARGET [SECONDS]` with targets `smtp_session`, `inbound_message`, `dns_records`, `imap_message`, `imap_commands`, `imap_framing`.

## Known limits
- Full disk: `serve` keeps a 16 MiB `reserve` file that the store gives up to start or to delete mail. Not exercised on a really full filesystem (needs root to mount one); it is not re-created until the next start. Backups (7.8) should leave it out.
- `mailadmin quarantine` and `bootstrap` need the server stopped and must run as the data directory's owner.
- The setup token has nowhere to be used until the HTTP routes exist (7.3).
- Port 25 limits (open for the owner): two client addresses can still hold all 10 slots for up to 30 min at a time (limits 10 total, 5 per client are Maddy parity). 50 recipients per message is below the 100 that RFC 5321 asks a server to take; senders deliver the rest separately.
- Senders written as address literals (`<a@[192.0.2.1]>`) are refused by `smtp-proto`.
- SPF void-lookup limit (2) is not enforced (03 4.1).
- Large messages are checked one at a time; with slow DNS others wait, and a sender that gives up may send twice.
- Open SMTP connections are cut without `421` on shutdown.
- IMAP: a command longer than 64 KiB outside literals ends the connection, which a very long UID list (about 10,000 numbers) reaches. `\Recent` is never set.
- IMAP: a stranger who fails 5 times against an account also delays the owner's next sign-in there (the approved per-account rule; owner decision pending). `STORE` and `COPY` commit message by message under the store lock, which may be slow for thousands at once on the VM disk (not measured there).
- For later stages (from break-testing): restoring an older database reuses UIDs under the same UIDVALIDITY, so the restore (7.8) must raise UIDVALIDITY; IMAP CREATE must drop a trailing `/` and cap folders per account (5.3); sign-in must check `accounts.status` and `recovery_required` (7.3); password hashing must not run while the store is held (R2/R5 wiring).
- `release-switch.sh` runs only `--version` before switching; `check-config` (02 section 9) arrives in R5.
- Creating mailboxes and setting passwords has no command or screen yet (R5, 7.4): until then only tests can create accounts, so a deployment would have no mailbox.
- Reserved mailbox names are recognised by `Address::is_reserved`; the create route (7.4) must refuse them.
- `mailadmin.service` runs `serve --config`, which now serves 25 and 993; it has not run under the unit's sandbox, and needs the secrets file the unit loads.
- The deploy health check watches PID and restart count only; probe `/api/health` once the real server exists.
- The Maddy baseline uses the repository's 0.9.5 test fixture, not the removed production config (`rust/harness/README.md`).
- Owner action open: change the old mailbox password anywhere it is still used (D-142).
- Frontend CSRF header (D-155) is R5 work.
