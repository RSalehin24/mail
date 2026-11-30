# Prompt for the planning session

Paste the block below into a new Claude Code session in `/home/reyan/Documents/mail`.

```
You are starting the planning phase of a from-scratch rebuild of the Mail Admin application (self-hosted mail for rsalehin24.me). Read, in this order: planning/STATUS.md, planning/RUST-MAIL.md, planning/SUBDOMAINS.md, and decisions D-133 to D-138 in planning/DECISIONS.md. Follow CLAUDE.md and AGENTS.md exactly, especially the AskUserQuestion rule, the Autonomy rule and the $0 / production rules.

## 1. Scope of this session
PLANNING ONLY. Produce a detailed, reviewable plan. Do not write application code, add dependencies, or change anything live (no ssh writes, DNS, Cloudflare, Brevo, firewall, deploy). Read-only inspection of the repo and the VM is allowed. Moving documentation files (step 2) is the only change to the repo besides new plan files, and only after the owner approves the layout.

## 2. Step zero: reorganise the documentation (needs approval first)
The planning/ folder is old and becomes an archive. All documentation moves under docs/ in a clear folder tree.
1. Inspect what exists: planning/, docs/ (it already holds files), README.md, CLAUDE.md, tests, tools and Makefile references to planning/ paths (rg "planning/").
2. Propose the layout. Suggested shape (adjust to what you find):
   docs/status/        current STATUS and the resume state
   docs/decisions/     DECISIONS log (keep D- numbers, no renumbering)
   docs/runbook/       RUNBOOK and operating procedures
   docs/rewrite/       all new plan files from this session
   docs/reference/     third-party and background documents
   docs/archive/       the old planning/ material, kept as it was, marked archived
3. Ask the owner with AskUserQuestion to approve the layout and the list of moves. Use `git mv` only; delete nothing; keep history.
4. After approval: move the files, fix every reference (CLAUDE.md pointers, README, scripts, tests), run the repo checks that cover docs references, and record the change in the decisions log the same day.

## 3. Decided by the owner (do not re-open)
- Replace Maddy with our own mail server written for our needs, in Rust (or another lightweight language only if you can show it is better, with evidence). VM: e2-micro, 952 MB RAM, $0 cost goal; Maddy uses 16 MiB and the dashboard 21 MiB today.
- ONE application: a single deployable (one binary, one container, one release artifact, one config) that contains the mail server, the dashboard API and the web UI. This replaces today's split of Maddy plus a Python dashboard plus host workers.
- The whole backend is replaced: SMTP 25 and submission 587, IMAP 993, queue, relay, TLS/ACME, dashboard API, host/helper workers, backups, monitors.
- The React frontend in frontend/ stays. First analyse it (structure, pages, state handling, build, the API contract in frontend/src/api.ts and backend/routes_*.py, auth flow, tests, `make browser`). It changes only for subdomain management: a Settings > Domains tab (add, check, remove subdomains) and a Domain select in Create Mailbox. The new backend serves the same endpoints plus new domain endpoints.
- Multi-subdomain mail is first class: library.rsalehin24.me, cloud.rsalehin24.me, more later. Each subdomain mailbox is its own account (for example no-reply@library.rsalehin24.me). Today inbound goes Cloudflare Email Routing, then a Worker, then delivery.rsalehin24.me, and the subdomain is dropped; the new design must keep it. Outbound is the Brevo relay.
- Production keeps running on Maddy until a shadow period passes and the owner approves a T3 cutover with a restore point and a rehearsed rollback.

## 4. Facts to re-verify (check, do not trust)
Maddy resource use; what the dashboard asks of Maddy (helper/maddy.py, host/*); the live Maddy config (/opt/maddy/config/maddy.conf, read-only over ssh); the data stores (imapsql.db, credentials.db, the state database, archives, Restic backups to R2 at 03:00 Asia/Dhaka); the frontend's real API usage.

## 5. The plan is a tree, with saved state
- Structure the whole plan as a numbered tree: major steps (1, 2, 3), sub steps (1.1, 1.2), sub-sub steps (1.1.1) and deeper where needed. One node = one small, checkable piece of work.
- Every node records: id, title, status (todo, doing, done, blocked), depends-on, size in hours and minutes, exit criteria, and the owner decision it needs (if any).
- Keep two files, updated as you work, so any session can resume exactly where the last stopped:
  docs/rewrite/PLAN-TREE.md  the full tree with node status
  docs/rewrite/STATE.md      current node, next action, open blockers, last updated, and the one-line resume instruction
- Update STATE.md after every finished node, before asking the owner a question, and at the end. A new session must be able to continue from STATE.md alone.

## 6. Design approval gate
Every design document starts as Status: Draft. Nothing is final until the owner approves it through AskUserQuestion; then set Status: Approved, with the date and the D- number. Do not treat any design as final, and do not plan implementation stage R0 as ready, before that approval. Ask per major document, not once for everything.

## 7. Deliverables (under docs/rewrite/, short and concrete, tree-numbered)
00-INVENTORY.md      Every behaviour of the current backend that must survive, from backend/, helper/, host/, shared/ and the tests: API routes with request and response shapes; auth (password, TOTP, email codes); sessions; mailbox lifecycle; deletion with retention and restore; forwarding; relay and quota; delivery history; monitors and alerts; backups and restore; systemd units and workers; the DNS-update boot service. Mark each item keep, change or drop, with the reason.
01-FRONTEND.md       Analysis of the current frontend and the exact changes for subdomain management (screens, components, API calls, tests), embedding or serving it from the single application.
02-ARCHITECTURE.md   Processes and modules (single binary), data model (storage format, SQLite schema, migration from imapsql.db and credentials.db), concurrency and crash safety (never lose accepted mail; fsync before 250), memory budget, config, logging, image layout, how it fits docker-compose on the VM.
03-PROTOCOLS.md      Exact SMTP, submission and IMAP command subset with the RFCs; client matrix (Thunderbird, Apple Mail, Gmail app, K-9, Outlook); SPF, DKIM, DMARC; bounce and retry rules; TLS and ACME (DNS-01 via Cloudflare); rate and abuse limits.
04-DOMAINS.md        Multi-domain design: domain table, DNS checks (MX, SPF, DKIM, DMARC, routing), per-subdomain Cloudflare and Brevo steps, the subdomain-aware inbound alias, the API, and the checklist the owner does outside the app. Integrate it into the current design; do not copy the superseded Maddy include-file idea.
05-DEPENDENCIES.md   Candidate crates per need (async runtime, TLS, SQLite, DNS, MIME, DKIM/SPF/DMARC, ACME, fuzzing) with maintenance status, licence, size, alternatives; verify against crates.io and docs, never guess names or versions. Evaluate Stalwart as a reference or library and say honestly what you would take. Every dependency needs owner approval and a D- entry.
06-TEST-STRATEGY.md  Unit, property and fuzz tests for parsers; IMAP conformance; real-client checks; reuse of the 27 real-Maddy scenarios and 93 integration tests; load and kill -9 crash tests; a harness that feeds the same mail to Maddy and the new server.
07-SECURITY.md       Threat model for an internet-facing parser, auth, secrets, limits, no unsafe, update policy.
08-MIGRATION-AND-CUTOVER.md  Shadow period (alternate ports, mirrored mail, at least 14 days), data import, backup and restore changes, rollback, the T3 gates, what the owner approves and when.
09-ROADMAP.md        Stages R0 to R7 (refine RUST-MAIL.md) as tree nodes with tasks, exit criteria, hours, risks, and the order that gets subdomain mail working earliest, including whether library and cloud run on an interim Maddy domain list.
10-OPEN-DECISIONS.md Every decision still needed from the owner, worded so it can go straight into AskUserQuestion.

## 8. Method
- Use Explore or parallel agents for broad reads; keep conclusions, not file dumps.
- Be honest about effort and risk. IMAP is the hardest part; say what a first release would cut.
- Ask with AskUserQuestion (up to 4 per call, recommended option first) for: the doc layout (step 2), crate policy, code location (rust/ in this repo or a new repo), the interim subdomain path on Maddy, whether Restic stays the backup tool, any scope cut, and each design approval (section 6). Record every answer in the decisions log the same day.
- Do not commit or push unless asked. Keep replies short. Write durations as hours and minutes.

## 9. End state
The docs are reorganised and approved, the plan tree and STATE.md exist and are current, every design document is approved or has its open question asked, and the owner can approve stage R0.
```
