# Custom Rust mail server: plan (D-137)

Status: plan only. No code, no dependency, no live change yet. Owner chose "Build a custom Rust server" (AskUserQuestion, 2026-12-01) over keeping Maddy.

## Facts measured 2026-12-01 (read-only)
- VM: 952 MB RAM, 309 MB used. Maddy uses 16 MiB, the dashboard 21 MiB, mail data 1.6 MB. Maddy is already light, so the gain is one managed application and native multi-domain support, not memory.
- Workstation has Rust 1.100.1 (cargo, rustc). The VM runs Docker, so the server ships as a static binary in a small image.

## Non-negotiables
- Maddy keeps serving the 9 live mailboxes until the new server passes the shadow period and the owner approves a cutover (T3, restore point, rollback script).
- Mail must never be lost: delivery is acknowledged only after the message is fsynced to storage; the queue is crash-safe.
- All current Maddy behaviour the dashboard relies on stays: accounts and passwords, quotas, forwarding, archives and restore, backups (Restic), relay through Brevo, sender-must-match-login, reserved names.

## Scope (what must be written)
1. **Storage**: Maildir-style files plus a SQLite index (accounts, folders, UIDs, flags, domains). Import from Maddy's `imapsql.db` and `credentials.db` (read-only first).
2. **SMTP inbound (25)**: STARTTLS, SPF, DKIM, DMARC checks, require MX, rate limits, domain routing from the domain table, subdomain-aware delivery.
3. **Submission (587)**: auth, From must match login, queue with retries and bounces, relay through Brevo.
4. **IMAP (993)**: the subset real clients need: CAPABILITY, LOGIN/AUTHENTICATE PLAIN, LIST/LSUB, SELECT, FETCH, STORE, SEARCH, UID variants, APPEND, COPY, EXPUNGE, IDLE, NAMESPACE, STATUS; tested with Thunderbird, Apple Mail, Gmail app, K-9.
5. **TLS and ACME**: certificate from Let's Encrypt (DNS-01 through Cloudflare), renewal, reload without restart.
6. **Domains**: domain table, add/remove, DNS checks (the design in SUBDOMAINS.md becomes native; no include file).
7. **Control API** for the dashboard (local socket): accounts, domains, queue, metrics, logs.

## Stages and gates
| Stage | Output | Gate |
|---|---|---|
| R0 | Cargo workspace, CI-style `make rust-check` (fmt, clippy -D warnings, tests), protocol test harness reusing the existing Maddy test scenarios | owner approves crates |
| R1 | Storage plus import from Maddy data, round-trip test | unit and property tests |
| R2 | SMTP inbound and local delivery, auth checks | interop tests with real senders on a test domain |
| R3 | IMAP subset | client matrix passes, imaptest-style conformance |
| R4 | Submission, queue, relay, bounces | send/receive through Brevo on a test address |
| R5 | ACME, domains, control API, dashboard adapter | existing dashboard integration tests pass against the new server |
| R6 | Shadow period: new server on alternate ports with mirrored copy of mail, monitored | at least 14 days, no loss, no client issue |
| R7 | Cutover (T3): restore point, DNS/port switch, Maddy kept stopped for rollback | owner approval, rollback rehearsed |

## Risks
- IMAP edge cases and client quirks (largest). Mitigation: client matrix and conformance tests, subset only.
- Security surface of a new internet-facing parser: fuzz the SMTP/IMAP/MIME parsers; no `unsafe`; memory-safe language helps.
- Deliverability regression: outbound stays on Brevo, so reputation is unchanged.
- Time: realistically weeks to months of work, not days.

## Interim
Subdomains (`library`, `cloud`) can run on Maddy with a simple domain list while this is built, or wait for R5.
