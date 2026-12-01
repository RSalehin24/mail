# 09 Roadmap

Status: Approved (2026-12-01, D-147)
The tree with every node, size and status is `PLAN-TREE.md`; this file is the stage view: purpose, exit evidence, risk, and the order. It refines `docs/archive/RUST-MAIL.md`.

## 1. Stages
| Stage | Purpose | Tree | Working time | Exit evidence (gate) | Main risk |
|---|---|---|---|---|---|
| R0 | Foundation: workspace, checks, harness, static binary and systemd unit skeleton | 2 | 9 h 30 min | `make rust-check` green; harness baseline against Maddy; owner approved the crate set | crate approval delays |
| R1 | Storage, accounts, passwords, enrolment, quarantine and restore | 3 | 17 h 30 min | crash tests; quarantine and restore tests | durability edge cases |
| R2 | SMTP inbound, SPF/DKIM/DMARC | 4 | 31 h 30 min | conformance table; fuzz clean; corpus behaves as 03 says | DNS edge cases; Cloudflare-forwarded authentication rules |
| R3 | IMAP subset | 5 | 66 h 0 min | `imaptest` table; client matrix | client quirks; BODYSTRUCTURE fidelity (largest risk of the project) |
| R4 | Submission, queue, relay, bounces, forwarding | 6 | 28 h 0 min | scenarios from `tests/maddy/test_submission.py`; kill -9 tests; real send through Brevo | relay TLS and quota behaviour |
| R5 | ACME, domains, control API, dashboard, native backup, UI embed | 7 | 121 h 0 min | `tests/integration`, `tests/runtime` and `make browser` pass against the Rust binary | size of the API port (42 handlers plus tasks); backup/restore parity |
| R6 | First deployment on the clean VM: host set-up, loopback dry start, go live | 8 | 5 h 0 min | self-tests, restore from native backup, ports and certificate | mail is down until this stage; no second server (D-145) |
| R7 | Acceptance with the owner, then subdomains `library` and `cloud` | 9 | 7 h 10 min | mail in and out, five clients, backup, per-subdomain live tests | real-sender behaviour first seen live |
| R8 | Trim the clean server (the big clean-up is done, D-145): second pass on measured idle memory | 9b | 2 h 0 min | numbers recorded against 02 section 13 | none significant |
Total 287 h 40 min working time (native backup D-142, clean server D-144, no shadow period D-145).

## 2. Honest effort and risk
- The mail server is the smaller cost. Today's backend (42 API handlers, auth with TOTP and email codes, sessions, relay, backups, recovery archives, monitors, 448 unit and 94 integration tests) is a large product; the port is R5 and is the biggest block of work (121 h 0 min), larger than IMAP in hours but with lower risk because the tests already exist.
- IMAP (R3) is the largest uncertainty: BODYSTRUCTURE and SEARCH on arbitrary real-world MIME, and client quirks that only show with real clients. The estimate is 66 h 0 min with a spread of plus 60%.
- Resource gain is nil: today Maddy uses 11.5 MiB and the dashboard 20.3 MiB; the benefit is one managed application, native multi-domain support and removal of the Python and helper layers (00-INVENTORY part C).
- Production data is tiny (1 account, 23 messages), so a data-loss bug has small blast radius today but the design must be right for more accounts and for the tests to mean something.

## 3. What a first release (R7) can cut, and what each cut saves
| Cut | Saves | Cost to the owner |
|---|---|---|
| SEARCH limited to the common keys (no BODY/TEXT full text) | 3 h 0 min | search in the mail client falls back to client-side search for body text |
| No MOVE, clients use COPY plus STORE plus EXPUNGE | 2 h 0 min | slightly slower moves in Apple Mail and Thunderbird |
| No IMAP QUOTA, CONDSTORE, SORT, THREAD | 0 (already out of the plan) | none identified |
| ~~Backups stay on the Restic binary~~ (owner chose native backup, D-142) | 0 | not available |
| Forwarding to outside addresses keeps using Cloudflare routing | 6 h 0 min | forwarding stays a Cloudflare-side feature, not native |
| Drop the five unused API routes (00 summary item 1) | 3 h 0 min | none (no UI caller) |
| Deleted-mailbox archives keep today's format, restore only by CLI (as now) | 4 h 0 min | same as today |
| Skip ARC validation and rely on a simple Cloudflare trust rule | 4 h 0 min | slightly less precise authentication of routed mail |
The recommended first release takes the drop-unused-routes and archive rows; the others are offered in 10-OPEN-DECISIONS (the Restic cut is gone: native backup was chosen).

## 4. Order that gets subdomain mail working earliest
1. **Decided (D-141): Option B, wait for Rust. The text of option A is kept for the record.**
1. **Option A (not chosen): interim on Maddy (tree 10, 17 h 0 min).** A small T3 change gives `library` and `cloud` mail within about a week: domain list in the existing state database, validation, a Domain select and a Domains tab (the frontend work is reused by 7.12 unchanged), one edit of `maddy.conf` (`local_domains` plus a bounce destination; no rewrite needed because the new subdomains use direct MX, 04 section 4.1), then the per-subdomain DNS and Brevo steps (04 section 6). Python code written for this is thrown away at R7; the frontend and the DNS and Brevo setup are kept. The rollback is the previous image and a copy of `maddy.conf`.
2. **Option B (chosen, D-141): wait for the Rust path.** Subdomain mail arrives at R7 only (D-145 also took mail offline until R6) (after about 3 to 5 months of calendar time). No throwaway code and no live Maddy change, but `library` and `cloud` wait.
3. **Option C: Rust first for the subdomains only.** Run the new server as the MX for the subdomains only (direct mode) after R2 to R4, leaving the apex on Maddy. Gets Rust into production early with a small blast radius and exercises the real path, but it needs port 25 on the same IP (Maddy holds it today), so it would need a second public IP (costs money, against the $0 goal) or a port-25 proxy in front of both servers. Not recommended.
The order of Rust stages is R0, R1, R2, R3, R4, R5 because every later stage depends on storage and the protocol work; domain support (7.7) is early inside R5, and the domain table schema is in R1 (3.1), so subdomain mail is native from the first delivered message.

## 5. Gates between stages
Each stage ends with: checks green, the stage's exit evidence recorded in `STATE.md`, a D- entry for decisions taken, docs updated in the same change, and the owner's approval before the next stage starts (R1 to R3 are already approved, D-153; R4 onwards is not). T3 steps (anything on the VM, DNS, Cloudflare or Brevo) need their own approval per CLAUDE.md.

## 6. Tooling and environment assumptions
Rust 1.100.1 is installed on the workstation; the VM only runs the built static binary under systemd (no Docker on the server after R8; Docker and Maddy were removed from the VM on 2026-12-01 (D-145); Docker remains on the workstation for the real-Maddy test fixtures). Docker, Buildx and Chrome (`MAIL_ADMIN_CHROME`) stay as workstation build and test tools. New tools (`cargo-deny`, `cargo-audit`, `cargo-fuzz` on nightly, `imaptest`, `testssl.sh`, `swaks`) each need owner approval and a D- entry; they are listed in 05-DEPENDENCIES and 10-OPEN-DECISIONS.
