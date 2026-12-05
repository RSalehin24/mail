# Plan tree: Mail Admin rebuild (one Rust application)

Status: Approved (2026-12-01, D-147). Updated 2026-12-01. Current state and the resume instruction are in `STATE.md`.
Status values: `todo`, `doing`, `done`, `blocked`. Sizes are focused working time in hours and minutes for one developer (Claude with the owner reviewing), including self-review and tests; they are estimates with the stated spread. Calendar time is longer: owner approvals and rate limits are not working time.
Design documents (each `Status: Draft` until the owner approves it through AskUserQuestion, then `Approved` with date and D- number): 00-INVENTORY, 01-FRONTEND, 02-ARCHITECTURE, 03-PROTOCOLS, 04-DOMAINS, 05-DEPENDENCIES, 06-TEST-STRATEGY, 07-SECURITY, 08-MIGRATION-AND-CUTOVER, 09-ROADMAP, 10-OPEN-DECISIONS.

## 0. Owner decisions already taken (not re-opened)
| Id | Decision | Where recorded |
|---|---|---|
| 0.1 | Replace Maddy with our own Rust mail server; one application (mail, dashboard API, web UI) | D-136, D-137, D-138 |
| 0.2 | The whole backend is replaced; the React frontend stays and changes only for subdomain management | D-138 |
| 0.3 | Multi-subdomain mail is first class (`library`, `cloud`, more later); each subdomain mailbox is its own account | D-134, D-135 |
| 0.4 | ~~Production stays on Maddy until a 14-day shadow period~~ superseded by D-145: Maddy and Docker removed 2026-12-01, no shadow period, mail down until the first deployment | D-145 |
| 0.5 | Docs layout: `docs/archive/` (old planning), `docs/plan/` (this plan) | D-139 |
| 0.6 | Code lives in `rust/` in this repo; no interim subdomain change on Maddy; Brevo key not rotated; 1 live account confirmed | D-141 |
| 0.9 | Clean-up done on the live VM on 2026-12-01 with an offline restore point in `~/mail-restore-point-20261201/` | D-145 |
| 1.0 | First deployment is a first install: nothing is imported; unrecorded files are quarantined and restorable | D-156, D-157 |
| 0.8 | The server runs only the application: no Docker, no Maddy, no unrequired packages; native systemd service, clean minimal host (02 section 13, stage R8) | D-144 |
| 0.7 | Own custom server (no Stalwart spike); password reset at cutover (no hash import); native Rust backup instead of Restic; plaintext passwords removed from the tracked doc | D-142 |

## 1. Planning session (this session)
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 1.1 | Reorganise documentation | done | 0.5 | 0 h 20 min | files moved with `git mv`, references fixed, D-139 logged | answered |
| 1.2 | Gather facts (read-only) | done | none | 2 h 0 min | each source below produced a file | none |
| 1.2.1 | Backend inventory (42 handlers, auth, schema, numbers) | done | | | merged in 00 part A | |
| 1.2.2 | Helper, host, shared, image inventory | done | | | merged in 00 part B | |
| 1.2.3 | Live VM facts (config, data, units, logs) | done | | | merged in 00 part C | |
| 1.2.4 | Frontend analysis and subdomain spec | done | | | 01-FRONTEND.md | |
| 1.2.5 | Crate research | done | | | 05-DEPENDENCIES.md | |
| 1.3 | Write design documents 00 to 10 | done | 1.2 | 4 h 0 min | all eleven files exist as Draft | none |
| 1.4 | Ask approvals, one document at a time | done | 1.3 | 1 h 0 min | each document Approved or its question asked | per document |
| 1.5 | Handle the Brevo key exposure | done | none | 0 h 5 min | owner chose not to rotate (D-141) | answered |
| 1.6 | Record answers in `docs/archive/DECISIONS.md` the same day | done | | | D-140 and later | |

## 2. R0 Foundation (needs 1.4 approval of 02, 05, 06, 09)
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 2.1 | Approve the R0 crate set; log each in DECISIONS | done | 1.4 | 0 h 30 min | D- entry per crate | crate policy |
| 2.2 | Create the Cargo workspace (code location per decision) with `forbid(unsafe_code)`, clippy and rustfmt config, `rust-toolchain.toml` | done | 2.1 | 1 h 30 min | empty workspace builds | code location |
| 2.3 | `make rust-check` (fmt, clippy -D warnings, test, deny; `cargo audit`, D-155) | done | 2.2 | 1 h 30 min | green in a clean checkout | |
| 2.4 | Differential and protocol harness skeleton (Python and shell; real Maddy runs in a container on the workstation only) | done | 2.2 | 3 h 0 min | corpus replay against Maddy produces a baseline report | |
| 2.5 | Static musl binary, `mailadmin.service` unit, release layout, `deploy.sh` and `rollback.sh`, `systemd-analyze security` baseline (no Docker on the server, D-144) | done | 2.2 | 2 h 0 min | binary runs `--version` on the workstation under the same unit hardening, under 25 MB | |
| 2.6 | Test-mode server stub (`--test-mode`, `/api/health` only; fake clock, Cloudflare and Brevo move to R5) | done | 2.2 | 1 h 0 min | stub answers `/api/health` | |
| | **R0 total** | | | 9 h 30 min | | |

## 3. R1 Storage
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 3.1 | SQLite schema v1 and migration runner (mail tables: accounts, folders, messages, domains; the admin tables arrive with 3.6) | done | 2.3 | 4 h 0 min | schema tests, migration forward test | |
| 3.2 | Message file store (tmp, fsync, rename, index row), startup repair scan | done | 3.1 | 5 h 0 min | crash tests at each step | |
| 3.3 | Accounts and folders: create with six special folders, UIDs, UIDVALIDITY; folder create, rename, delete (special folders protected); account delete (no archive: 7.4); no mailbox quota (D-155) | done | 3.1 | 4 h 0 min | property tests for UID invariants | |
| 3.4 | Password hashing (Argon2id m=64 MiB, t=3, p=1, one at a time); no Maddy hash import, the password is reset at cutover (D-142) | done | 3.3 | 1 h 30 min | known-vector tests | approved (D-153) |
| 3.5 | ~~Importer~~ dropped: the server starts empty (D-156) | done | | 0 h 0 min | not built | answered |
| 3.6 | First-run enrolment: `mailadmin bootstrap` (token, password, TOTP, recovery codes); no import of the old dashboard state (D-146) | done | 3.1 | 1 h 0 min | enrolment tests in `crates/web`; the `/api/setup` JSON and QR are checked with the route in 7.3 | |
| 3.7 | ~~Exporter~~ dropped (D-156) | done | | 0 h 0 min | not built | answered |
| 3.8 | Quarantine instead of deletion, list and restore (`mailadmin quarantine`), refusal to start on a lost database | done | 3.2 | 2 h 0 min | tests in `crates/store` | answered (D-156, D-157) |
| | **R1 total** | | | 17 h 30 min | | |

## 4. R2 SMTP inbound (port 25)
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 4.1 | SMTP command parser and state machine (pure), RFC example tests | done | 2.3 | 5 h 0 min | table tests, fuzz target 30 min clean | |
| 4.2 | Listener, STARTTLS, limits, timeouts, per-IP permits | done | 4.1 | 5 h 0 min | slow-loris and limit tests | |
| 4.3 | TLS (rustls) with a static certificate; hot swap point | done | 4.2 | 2 h 30 min | TLS 1.2/1.3 test, injection test | |
| 4.4 | Recipient resolution: domains, delivery alias rewrite, plus tags, postmaster | done | 3.3 | 3 h 0 min | rewrite table tests, 04 section 3 | |
| 4.5 | Message intake: size, headers, trace headers, fsync before 250 | done | 3.2, 4.2 | 3 h 0 min | crash test passes | |
| 4.6 | SPF, DKIM, DMARC, require-MX with quarantine to Junk (the Cloudflare trust rule moves to R5 with ARC) | done | 4.5 | 8 h 0 min | corpus behaves as 03 says | approved (D-153) |
| 4.7 | Resolver with timeouts and negative cache; fake resolver for tests | done | 4.6 | 2 h 0 min | tests with fake DNS | |
| 4.8 | Interop run against real senders on a test domain | todo | 4.6 | 3 h 0 min | Gmail and Outlook.com test mails accepted | owner approval for the live test |
| | **R2 total** | | | 31 h 30 min | | |

## 5. R3 IMAP (the hardest part)
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 5.1 | IMAP tokenizer and command parser (literals, LITERAL+, sequence sets), RFC 3501 examples | done | 2.3 | 8 h 0 min | own parser, encoder and framing since D-167 (first built on `imap-codec`/`imap-next`, D-160); parser, scanner and sequence-set tests | |
| 5.2 | Session state machine and responses; LOGIN, AUTHENTICATE PLAIN, CAPABILITY, NOOP, LOGOUT, ID | done | 5.1, 3.4 | 5 h 0 min | auth tests incl. throttle | |
| 5.3 | LIST, LSUB, STATUS, SELECT, EXAMINE, CREATE, DELETE, RENAME, SUBSCRIBE, NAMESPACE | done | 5.2, 3.3 | 7 h 0 min | tests in `crates/imap`; imaptest | |
| 5.4 | MIME structure: BODYSTRUCTURE, ENVELOPE, section addressing, partial fetch | done | 5.1 | 10 h 0 min | structure and section tests in `crates/imap` | |
| 5.5 | FETCH, UID FETCH, STORE, COPY, MOVE, EXPUNGE, UID EXPUNGE | done | 5.3, 5.4 | 10 h 0 min | flag and UID invariants, imaptest rows | |
| 5.6 | SEARCH and UID SEARCH (subset in 03 section 5.3) | done | 5.5 | 6 h 0 min | search table tests | |
| 5.7 | APPEND, IDLE with in-process notifications, UNSELECT, CLOSE, CHECK, ENABLE | done | 5.5 | 6 h 0 min | IDLE latency under 1 s | |
| 5.8 | `imaptest` conformance run and fixes | done | 5.7 | 8 h 0 min | stress, checkpoints and random runs clean; scripted compliance files not run (not in the image) | approved (D-153) |
| 5.9 | Client matrix: Thunderbird, Apple Mail, Gmail app, K-9, Outlook | todo | 5.8 | 6 h 0 min | result table committed | owner clients |
| | **R3 total** | | | 66 h 0 min | | |

## 6. R4 Submission, queue, relay, bounces
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 6.1 | Submission listener (587): STARTTLS, AUTH PLAIN and LOGIN, From and Sender must match | built 2026-12-02 (session, listener, `serve` wiring; not run against real clients) | 4.3, 3.4 | 5 h 0 min | ports `tests/maddy/test_submission.py` scenarios | |
| 6.2 | Outbound queue (files plus rows), retry schedule, expiry | built 2026-12-02 (records, repair, schedule, worker); crash tests are 6.7 | 3.2 | 6 h 0 min | crash tests, schedule table tests | |
| 6.3 | Relay client to Brevo (STARTTLS, AUTH, verified TLS, timeouts 15 s, 30 s, 2 min) | built 2026-12-02 (client, worker, fake-relay tests; `serve` starts it when `[relay]` is set) | 6.2 | 5 h 0 min | fake-relay tests, TLS failure tests | |
| 6.4 | Bounces (DSN) to local senders, drop for non-local | built 2026-12-02 (one DSN per message into the sender's INBOX) | 6.2 | 3 h 0 min | backscatter tests | |
| 6.5 | Native forwarding (outside address) with loop limit | built 2026-12-02 (rules table, port 25 and submission; rules are created by tests only until the dashboard, R5) | 6.2, 4.4 | 4 h 0 min | forwarding scenarios | |
| 6.6 | Real send and receive through Brevo to a test address | done 2026-12-02 (SPF, DKIM, DMARC pass at Gmail, D-188) | 6.3 | 2 h 0 min | headers show SPF, DKIM, DMARC pass | owner approval; Brevo key from the restore point (D-141) |
| 6.7 | Kill -9 and disk-full tests for the queue | built 2026-12-02 (1,000-cycle run recorded in STATE) | 6.2 | 3 h 0 min | 1,000 cycles clean | |
| | **R4 total** | | | 28 h 0 min | | |

## 7. R5 ACME, domains, control API, dashboard
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 7.1 | ACME client with DNS-01 through Cloudflare, renewal, hot swap, staging tests | done 2026-12-04 (D-237; staging certificate issued and the challenge record removed; production run at deploy) | 4.3 | 8 h 0 min | staging certificate issued and swapped without restart | ACME crate answered (D-190) |
| 7.2 | HTTP server, TLS, security headers, work pools, admission (Host, Origin, JSON, 64 KiB), SPA fallback | done 2026-12-03 (`web::http`, `[web]`; break-test fixed, D-192) | 4.3 | 6 h 0 min | header tests, 01 section 7 | web crates |
| 7.3 | Auth: password, TOTP, recovery codes, email code, sessions, rate limits, `__Host-mail_admin` cookie, CSRF token | built 2026-12-03 (D-193; email codes with 7.5, Python auth suites in 7.14) | 7.2, 3.6 | 12 h 30 min | `tests/integration` auth files pass | |
| 7.4 | Mailbox routes (create, refusing reserved names, password, delete with retention, restore, list), idempotency by `request_id` | built 2026-12-03 (D-194; delete, retention and restore with 7.10) | 7.3, 3.3 | 10 h 0 min | `test_api`, `test_mailbox_validation` pass | |
| 7.5 | Relay settings, delivery test, quota (Brevo credits), history | built 2026-12-03 (D-195 to D-199; live delivery test arrived) | 7.3, 6.3 | 6 h 0 min | relay tests pass | |
| 7.6 | Forwarding routes and Cloudflare Worker sync (full-address table) | built 2026-12-03 (D-200: direct MX, no Worker sync; D-201) | 7.3, 6.5 | 6 h 0 min | forwarding tests pass | answered (D-200) |
| 7.7 | Domains: table, API, checks, background refresh (04) | built 2026-12-03 (D-203; break-test fixed, D-205) | 7.3 | 8 h 0 min | domain golden JSON, DNS checks with fake resolver | |
| 7.8 | Native backup (02 section 11): consistent capture, content-addressed encrypted chunks, S3 client with SigV4 for R2, 7 daily snapshots, verify by restore; backup routes; restore command | built 2026-12-04; live backup and restore to R2 passed 2026-12-05 (D-238, `prefix`); weekly throwaway-server restore not built | 7.3, 3.1 | 30 h 0 min | backup and restore test, scratch server starts on restored data, `GET /api/backups` shape kept | answered (D-142) |
| 7.9 | Monitors, alert mail, telemetry, TLS observation tasks | built 2026-12-03 (D-204, D-206, D-207; break-test fixed, D-209) | 7.3 | 6 h 0 min | monitor and alert tests pass | |
| 7.10 | Deleted-mailbox archive (AES-GCM), expiry task, restore | built 2026-12-03 (D-210, D-212; break-test fixed, D-213) | 7.4 | 5 h 0 min | recovery tests pass | archive key custody |
| 7.11 | Boot-time DNS update (task or unit) | built 2026-12-03 (D-208, break-test fixed D-211; live run with 7.1 or the deploy) | 7.2 | 2 h 0 min | IP-change test | |
| 7.12 | Frontend: Domains tab, Add Domain dialog, Domain select (01 section 6), CSRF header in `api.ts` (01 section 7.5) | done 2026-12-04 (D-217, D-219; lint, typecheck, reads, build and `make browser` with the domain scenario pass, D-224) | 7.7 | 9 h 30 min | lint, typecheck, `make reads`, `make browser` | |
| 7.13 | Embed UI assets, caching and CSP (01 section 7) | done 2026-12-04 (D-220 embedding, gzip, `--print-assets`; D-221 to D-224 Rust UI fixture, fake Brevo in a no-network sandbox, `make browser` passes with no CSP violation) | 7.2, 7.12 | 4 h 0 min | `make browser` against the Rust binary | |
| 7.14 | Run the whole `tests/integration` and `tests/runtime` suites against the Rust binary | done 2026-12-04 (D-229; `make rust-api`, map in `7.14-SUITE-MAP.md`; 500 on storage failure accepted, D-230) | 7.3 to 7.13 | 8 h 0 min | all pass or mapped with reasons | |
| 7.15 | Adding a subdomain creates its Cloudflare records (MX, SPF) and, with a Brevo API key, its Brevo domain and records and authenticates it; deleting removes them (D-231, D-232) | built offline 2026-12-04 (D-233); live run needs the owner's Cloudflare token and Brevo key | 7.7, 7.11 | 6 h 0 min | records created and removed against the fake; nothing live without the owner | token from the owner (D-231) |
| | **R5 total** | | | 121 h 0 min | | |

## 7b. R5b UI redesign (D-225; brief `docs/archive/FIGMA-BRIEF.md`, owner rules in the UI preferences)
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 7b.1 | `make preview`: the UI fixture for the owner's own Chrome on `https://localhost:8765`, fake data, Brevo unreachable | done 2026-12-04 (`tools/preview.sh`, `make preview-code`) | 7.13 | 1 h 0 min | owner can sign in and click through | answered (D-225) |
| 7b.2 | Foundations: tokens (green, light and dark), base CSS, inline SVG icon set, app shell (rail on desktop, bar on phone) | done 2026-12-04 | 7b.1 | 4 h 0 min | shell at 390, 834, 1280 light and dark | |
| 7b.3 | Components: button, field, select, checkbox, switch, tabs, dialog, table with pagination, status chip, tooltip, snackbar, loading, empty and error states | done 2026-12-04 | 7b.2 | 6 h 0 min | each used by a screen, keyboard and focus work | |
| 7b.4 | Screens: sign-in, Overview, Mailboxes, mailbox detail and its dialogs | done 2026-12-04 | 7b.3 | 6 h 0 min | functions kept | |
| 7b.5 | Screens: Forwarding, Incoming, Outgoing, sending history | done 2026-12-04 | 7b.3 | 4 h 0 min | functions kept | |
| 7b.6 | Screens: Deleted and Protected, Backups, Server, Settings (Security, Outgoing provider, Domains) | done 2026-12-04 | 7b.3 | 6 h 0 min | functions kept | |
| 7b.7 | Remove MUI and Emotion; browser checks moved to the new markup; lint, typecheck, reads, `make browser`; screenshots at 390, 834, 1280 light and dark | done 2026-12-04 (D-226; screenshots `build/screens/`) | 7b.4 to 7b.6 | 4 h 0 min | all pass | |
| 7b.8 | Owner review rounds and fixes | done 2026-12-04 (owner: final, D-230) | 7b.7 | open | owner says the UI is final | owner |
| | **R5b total** | | | 31 h 0 min + review | | |

## 8. R6 First deployment (08 section 5; no shadow period, D-145)
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 8.1 | Prepare the host: user, directories, `mailadmin.service`, config and secrets from the restore point | done 2026-12-05 (`check-config` passes on the VM; release `0.0.1-754291a`; first backup to R2 `native/` verified) | 7.14 | 1 h 30 min | `check-config` passes on the VM | credentials approval |
| 8.2 | Dry start on loopback: create the test mailbox, tunnelled IMAP, SMTP and dashboard checks, native backup and scratch restore | doing (running loopback-only since 2026-12-05; tests and go-live wait for the owner, D-239) | 8.1 | 2 h 30 min | all self-tests pass | |
| 8.3 | Go live on the real ports, production certificate, Cloudflare Worker update | todo | 8.2 | 1 h 0 min | ports answer, certificate valid | T3 approvals |
| | **R6 total** | | | 5 h 0 min | | |

## 9. R7 Acceptance and subdomains
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 9.1 | Approve stage R0 as ready (gate for section 2) | done | 1.4 | 0 h 10 min | all designs approved | owner |
| 9.2 | `deploy.sh`, `rollback.sh` (done in 2.5) and the runbook (`check-config` runs in the release switch since 2026-12-04) | doing | 2.5 | 2 h 0 min | deploy and rollback tested | |
| 9.3 | Acceptance with the owner: mail in and out, five clients, backup, monitors | todo | 8.3 | 3 h 0 min | results recorded in `STATE.md` | owner present |
| 9.4 | Subdomains `library` then `cloud`: DNS, Brevo, live test (04 section 6) | todo | 9.3 | 2 h 0 min | mail in and out per subdomain | per-step approvals |
| | **R7 total** | | | 7 h 10 min | | |

## 9b. R8 Trim the clean server (D-144, D-145; the big clean-up is done, 02 section 13)
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 9.5 | Remove Docker, Maddy, the dashboard and unrequired packages (done 2026-12-01, D-145) | done | | | 339 packages, nothing listening but SSH | answered |
| 9.6 | Second pass: measure idle memory after a reboot; candidates (rsyslog duplicate of journald, ubuntu-pro-client, networkd-dispatcher, console and keyboard setup, nvmf units, journald cap); remove what the measurement justifies | todo | 9.3 | 2 h 0 min | numbers recorded against 02 section 13 | owner approves the list |
| | **R8 remaining** | | | 2 h 0 min | | |

## 10. Interim: subdomains on Maddy (DROPPED by the owner, D-141: wait for Rust)
No nodes. Subdomain mail (`library`, `cloud`) arrives with the Rust cutover; the design is in 04-DOMAINS and the work in 7.7 and 7.12.

## 11. Totals (working time)
R0 9 h 30 min, R1 17 h 30 min, R2 31 h 30 min, R3 66 h, R4 28 h, R5 121 h, R6 5 h, R7 7 h 10 min, R8 remaining 2 h = **287 h 40 min** (about 7 weeks of full-time work; realistic calendar time is 3 to 5 months with reviews, spread of plus or minus 35%, and IMAP the largest uncertainty). No interim path (D-141).

## 10. R9 Product: one install per customer, setup on the IP, webmail (D-239; design 11-PRODUCT)
| Id | Title | Status | Depends | Size | Exit criteria | Decision |
|---|---|---|---|---|---|---|
| 10.1 | Settings in the database; `config.toml` reduced to data directory and listeners; migration from today's file | done 2026-12-05 (D-241, D-242) | 7.15 | 8 h 0 min | today's VM config migrates; check-config and tests pass | |
| 10.2 | Setup mode on the IP (one form: owner, domain, postmaster; restart), Setup checklist over the existing settings screens, certificate action, primary-domain records, backup form, finish and IP access closed (11-PRODUCT 3a) | built 2026-12-05 (D-243 to D-247): setup mode, Setup checklist, finish; certificate step tested only by the staging run; live run with 10.6 | 10.1 | 16 h 0 min | a clean data directory is set up end to end against doubles | |
| 10.3 | Host routing on 443: `admin.mail.<domain>` dashboard, `mail.<domain>` webmail, others refused | done 2026-12-05 (D-248; webmail routes arrive with 10.4) | 10.2 | 3 h 0 min | routing tests | |
| 10.4 | Webmail API: sign-in, list, read, compose and send, drafts, folders, labels, flags, search, attachments, live updates | done 2026-12-05 (D-249 to D-254): sign-in, folders, lists, search, message, sandboxed HTML, attachments, flags, move, delete, labels, send, reply, forward, drafts, uploads, live updates; three break-tests, findings fixed | 10.3 | 40 h 0 min | API tests and a break-test | FTS5 check |
| 10.5 | Webmail UI (same design system) with browser checks; HTML reading path security review | built 2026-12-05 (D-255, D-256): UI, conversation and settings API, HTML frame hardening, browser checks pass, review findings fixed; owner review next | 10.4 | 40 h 0 min | browser checks, review findings fixed | |
| 10.6 | Install command and customer guide; clean-VM install test | todo | 10.5 | 6 h 0 min | a fresh VM reaches a working mailbox through the wizard | live approval |
| | **R9 total** | | | 113 h 0 min | | |
