# Rewrite state

Last updated: 2026-12-01.

**Resume instruction:** read this file, then the current stage in `PLAN-TREE.md`, and continue at "Next action". Do not re-derive decisions (`docs/archive/DECISIONS.md`, latest D-157).

**Standing rule (D-152):** always keep working; run testing in parallel subagents; stop only for an owner decision, when no approved work is left, or when the owner says stop.

## Where things stand
- **Server:** the VM is clean (D-145): no Docker, no Maddy, no dashboard, **mail is down**, no backup job runs. Offline restore point `~/mail-restore-point-20261201/` (0700, holds secrets).
- **Branch:** `rewrite/rust-server`, local commits only, nothing pushed (D-153).
- **Designs:** 00 to 04 and 06 to 09 and PLAN-TREE approved; 05 approved for R0 (later crate sets approved per stage); 10 is a working list.
- **R0 done:** workspace, `make rust-check`, static musl binary (3.18 MB), systemd unit (`systemd-analyze security` 1.4), deploy and rollback scripts with tests, `/api/health` test stub, harness with a real-Maddy baseline. A testing subagent found deploy-script and stub bugs; all are fixed with regression tests. Idle memory of the proof binary about 2 MB.
- **R1 in progress:** `mailadmin-core::Address` and `mailadmin-store`: 3.1, 3.2 and 3.8 (quarantine and restore) done, 3.3 partly. Independently break-tested; its findings are fixed with regression tests, including a real `kill -9` test. Nothing is imported (D-156).

## Approved to run without asking again (D-153)
Stages R1, R2 (without the live real-sender test) and R3 (without real-client tests) with their listed crates and tools; local commits.

## Next action
1. Finish 3.3 (folder rename and delete, account delete), then 3.4 (Argon2id m=64 MiB, t=3, p=1, one at a time, D-155) and 3.6 (`mailadmin bootstrap`).
2. Spawn a testing subagent (D-152) on what changes, **and on the quarantine restore (`crates/store/src/quarantine.rs`, `mailadmin quarantine`) and the storage fixes made after the last break-test: none of these has been independently tested.**
3. Then R2 (approved, D-153). When its server loop is built, switch on tokio `rt-multi-thread` and `signal` (D-155). R4 onwards needs new approval.

## Known limits
- No free-space reserve yet: a completely full disk can block start-up and removal (add to 4.5).
- `mailadmin quarantine` needs the server stopped.
- `release-switch.sh` runs only `--version` before switching; `check-config` (02 section 9) arrives in R5.
- Reserved mailbox names are recognised by `Address::is_reserved`; the create route (7.4) must refuse them.
- `mailadmin.service` runs `serve --config`, which arrives in R5: the unit cannot be deployed before then.
- The deploy health check watches PID and restart count only; probe `/api/health` once the real server exists.
- The Maddy baseline uses the repository's 0.9.5 test fixture, not the removed production config (`rust/harness/README.md`).
- Owner action open: change the old mailbox password anywhere it is still used (D-142).
- Frontend CSRF header (D-155) is R5 work.
