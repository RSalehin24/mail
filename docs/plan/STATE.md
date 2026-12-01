# Rewrite state

Last updated: 2026-12-01.

**Resume instruction:** read this file, then the current stage in `PLAN-TREE.md`, and continue at "Next action". Do not re-derive decisions (`docs/archive/DECISIONS.md`, latest D-154).

**Standing rule (D-152):** always keep working; run testing in parallel subagents; stop only for an owner decision, when no approved work is left, or when the owner says stop.

## Where things stand
- **Server:** the VM is clean (D-145): no Docker, no Maddy, no dashboard, **mail is down**, no backup job runs. Offline restore point `~/mail-restore-point-20261201/` (0700, holds secrets).
- **Branch:** `rewrite/rust-server`, local commits only, nothing pushed (D-153).
- **Designs:** 00 to 04 and 06 to 09 and PLAN-TREE approved; 05 approved for R0 (later crate sets approved per stage); 10 is a working list.
- **R0 done:** workspace, `make rust-check`, static musl binary (3.10 MB), systemd unit (`systemd-analyze security` 1.4), deploy and rollback scripts with tests, `/api/health` test stub, harness with a real-Maddy baseline. A testing subagent found deploy-script and stub bugs; all are fixed with regression tests. Idle memory of the proof binary about 2 MB.
- **R1 started:** `mailadmin-core::Address` and the `mailadmin-store` crate: 3.1 and 3.2 done, 3.3 partly.

## Approved to run without asking again (D-153)
Stages R1, R2 (without the live real-sender test) and R3 (without real-client tests) with their listed crates and tools; local commits.

## Next action
1. Spawn a testing subagent on `rust/crates/store` and `crates/core` (not yet independently tested), including a real `kill -9` delivery test (06 section 5.1).
2. Finish 3.3 (folder rename and delete, account delete), then 3.4 (Argon2id; ask D6 parameters if the 07 values are not enough), 3.5 (importer, from the restore point's extracted copy), 3.6, 3.7.
3. At the next owner batch ask the `cargo audit` question (10-OPEN-DECISIONS Q8). R4 onwards needs new approval.

## Known limits
- `mailadmin.service` runs `serve --config`, which arrives in R5: the unit cannot be deployed before then.
- The deploy health check watches PID and restart count only; probe `/api/health` once the real server exists.
- The Maddy baseline uses the repository's 0.9.5 test fixture, not the removed production config (`rust/harness/README.md`).
- Owner action open: change the old mailbox password anywhere it is still used (D-142).
