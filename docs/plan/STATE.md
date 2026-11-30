# Rewrite state

Last updated: 2026-12-01 (session 1, planning only).

**Resume instruction:** read this file, then `PLAN-TREE.md`; continue at "Current node". Do not write application code, add dependencies or change anything live until stage R0 is approved (node 9.1).

**Standing rule (D-152):** always keep working; run testing in parallel subagents; stop only for an owner decision, when no approved work is left, or when the owner says stop.

## Current node
Stage R0 (PLAN-TREE section 2), started 2026-12-01 under D-149. Doing 2.2 workspace, then 2.3 `make rust-check`, 2.5 musl binary and unit, 2.6 test-mode stub, 2.4 harness skeleton.

## Next action
Continue the R0 nodes in order; after each node update PLAN-TREE status here. R0 exit: `make rust-check` green, build-proof binary measured (size, idle memory, build time) and reported against 02, owner informed. Then ask approval for stage R1 and its crates (argon2, time, thiserror, tracing, tempfile).

## Done
- 2026-12-01 live VM cleaned (D-145): Docker, Maddy, dashboard and unrequired packages removed after a verified offline restore point at `~/mail-restore-point-20261201/` (0700, holds secrets). **Mail is down** until the Rust server is deployed (R6).
- 1.1 Docs reorganised (D-139), not committed.
- 1.2 Facts: backend and host inventories, live VM facts, frontend analysis.
- 1.3 All documents 00 to 10 and PLAN-TREE written (Draft). Crate research (05) merged.
- Owner answers recorded: D-141 (Brevo key not rotated, 1 account, no Maddy interim, code in `rust/`), D-142 (plaintext passwords removed from the tracked doc, own server without Stalwart spike, password reset at cutover, native Rust backup).

## Open blockers
- Owner to rotate the password that was in `docs/maddy-mail-server-docs.txt` if any account still uses it (D-142). The file edit is uncommitted.
- Open decisions: 10-OPEN-DECISIONS groups B (crate policy, tools), C, D, E, G.

## Key findings that shape the plan
- Live data: 1 account, 23 messages; MX is Cloudflare Email Routing; Maddy 11.5 MiB, dashboard 20.3 MiB. There is no shadow period (D-145); safety comes from the test gates in 06 and the native backup.
- Working time estimate 290 h 40 min (R0 to R8, no shadow period); IMAP is the largest uncertainty; the API port plus native backup (R5, 119 h) is the largest block.
- Subdomain mail arrives at the Rust cutover (no Maddy interim, D-141).
- Owner requirement D-144: the server runs only the application (static binary, systemd, no Docker, no Maddy, no unrequired packages); new stage R8 cleans the host after the hold. Docs 02, 05, 06, 07, 08, 09, 10 and PLAN-TREE updated; all designs except 01 and 03 are still Draft and need re-approval with this change in mind.

## Design status
No document is approved. Every file in `docs/plan/` is `Status: Draft`.
