# Prompt for the planning session (paste this into a new Claude Code session in /home/reyan/Documents/mail)

```
Resume from planning/STATUS.md, then read planning/RUST-MAIL.md, planning/SUBDOMAINS.md and decisions D-133 to D-138 in planning/DECISIONS.md. Follow CLAUDE.md and AGENTS.md exactly, especially the AskUserQuestion rule and the $0 / production rules.

GOAL OF THIS SESSION: PLANNING ONLY. Produce a detailed, reviewable plan to build the mail application again from scratch in Rust (or another lightweight language if you can show it is better, with the evidence). Write no application code, add no dependency, and make no live change (no ssh writes, DNS, Cloudflare, Brevo, deploy). Read-only inspection of the repo and VM is allowed.

DECIDED BY THE OWNER
- Replace Maddy with our own mail server written for our needs, one managed application, as light as possible (VM: e2-micro, 952 MB RAM, $0 cost goal; today Maddy uses 16 MiB and the dashboard 21 MiB).
- The whole backend is replaced: mail server (SMTP 25/587, IMAP 993, queue, relay, TLS/ACME), dashboard API, host/helper workers, backups, monitors.
- The React frontend in frontend/ stays. It changes only for subdomain management: a Settings > Domains tab (add, check, remove subdomains) and a Domain select in Create Mailbox. The frontend's API contract (frontend/src/api.ts and the routes in backend/routes_*.py) is the compatibility target, so the new backend serves the same endpoints plus the new domain endpoints.
- Multi-subdomain mail is a first-class feature: library.rsalehin24.me, cloud.rsalehin24.me, more later; each subdomain mailbox is its own account (e.g. no-reply@library.rsalehin24.me). Inbound today goes Cloudflare Email Routing -> Worker -> delivery.rsalehin24.me and drops the subdomain; the new design must keep it. Outbound is the Brevo relay.
- Production keeps running on Maddy until a shadow period passes and the owner approves a T3 cutover with a restore point and a rehearsed rollback.

FACTS TO RE-VERIFY (do not trust, check): Maddy resource use; what the dashboard asks of Maddy (helper/maddy.py, host/*); the current Maddy config on the VM (/opt/maddy/config/maddy.conf, read-only); data stores (imapsql.db, credentials.db, state database, archives, backups with Restic to R2 at 03:00 Asia/Dhaka).

DELIVERABLES (write each as a file under planning/rust/, short and concrete)
1. 00-INVENTORY.md: every behaviour of the current backend that must survive, extracted from backend/, helper/, host/, shared/ and the tests (API routes with request/response shapes, auth: password + TOTP + email codes, sessions, mailbox lifecycle, deletion with retention and restore, forwarding, relay and quota, delivery history, monitors and alerts, backups and restore, the systemd units and workers, the DNS-update boot service). Mark each item keep, change or drop, with the reason.
2. 01-ARCHITECTURE.md: processes, crates/modules, data model (storage format, SQLite schema, migration from imapsql.db/credentials.db), concurrency and crash-safety (never lose accepted mail; fsync before 250/OK), memory budget, config, logging, how the existing frontend is served, container/image layout, how it fits docker-compose on the VM.
3. 02-PROTOCOLS.md: exact SMTP, submission and IMAP command subset with the RFCs, the client matrix (Thunderbird, Apple Mail, Gmail app, K-9, Outlook), SPF/DKIM/DMARC handling, bounce and retry rules, TLS and ACME (DNS-01 via Cloudflare), rate limits, abuse limits.
4. 03-DOMAINS.md: the multi-domain design (domain table, DNS checks for MX, SPF, DKIM, DMARC, routing, per-subdomain Cloudflare and Brevo steps, the subdomain-aware inbound alias), the API and the frontend changes, and the checklist the owner must do outside the app.
5. 04-DEPENDENCIES.md: candidate crates per need (async runtime, TLS, SQLite, DNS, MIME parsing, DKIM/SPF/DMARC, ACME, fuzzing), with maintenance status, licence, size and alternatives; verify against crates.io/docs, do not guess names or versions. Also evaluate Stalwart as a library/reference and say honestly what you would take from it. Each dependency needs the owner's approval and a D- entry.
6. 05-TEST-STRATEGY.md: how we prove it: unit, property and fuzz tests for parsers, IMAP conformance (imaptest-style), real-client checks, the reuse of the existing 27 real-Maddy test scenarios and 93 integration tests, load and crash tests (kill -9 during delivery), a comparison harness that feeds the same mail to Maddy and the new server.
7. 06-SECURITY.md: threat model for an internet-facing parser, auth, secrets handling, limits, no unsafe, update policy.
8. 07-MIGRATION-AND-CUTOVER.md: shadow period design (alternate ports, mirrored mail, >= 14 days), data import, backup and restore changes, rollback plan, the T3 gates, what the owner must approve and when.
9. 08-ROADMAP.md: stages R0 to R7 (refine RUST-MAIL.md) with tasks, exit criteria, size in hours for each, risks, and the order that gets subdomain mail working earliest. Include the question of an interim Maddy domain list for library and cloud.
10. 09-OPEN-DECISIONS.md: every decision still needed from the owner, phrased so it can go straight into AskUserQuestion.

METHOD
- Use Explore or parallel agents for broad reads; keep conclusions, not file dumps.
- Be honest about effort and risk (IMAP is the hardest part; say what would be cut for a first release).
- Ask the owner with AskUserQuestion (up to 4 per call, recommended option first) for: crate policy, code location (rust/ in this repo or a new repo), the interim subdomain path on Maddy, whether Restic stays the backup tool, and any scope cut. Record each answer in planning/DECISIONS.md the same day.
- Update planning/STATUS.md at the end. Do not commit or push unless asked. Keep replies short and use hours and minutes for durations.

END STATE: the plan files exist, open decisions are asked and recorded, and the owner can approve stage R0.
```
