# 08 Migration and first deployment

Status: Approved (2026-12-01, D-147)
Replaces the earlier shadow-period and cutover design. Owner decisions: D-144 (clean server, only the application) and D-145 (Docker and Maddy removed on 2026-12-01; no shadow period, no rollback to Maddy; Rust has all the focus).
Tier: deploying the new server, and any DNS, firewall, Cloudflare or Brevo change, stays T3 and is approved step by step.

## 1. Starting point (2026-12-01, after the clean-up)
- The VM runs only the Ubuntu base: 339 packages, SSH and the DNS resolver stub listening, no Docker, no Maddy, no dashboard, no timers of ours. Disk used 2.9 GB of 28 GB.
- **Mail is down.** Nothing listens on 25, 587, 993 or 443. Inbound mail routed through Cloudflare Email Routing and the Worker fails delivery (senders can get bounces) until the new server is deployed. The `mail@` and `website@` Email Routing rules that forward directly to Gmail are not affected. The boot-time DNS update is gone, so `mail.rsalehin24.me` can go stale if the ephemeral IP changes.
- Data: the old system was copied offline before removal: `~/mail-restore-point-20261201/` on the workstation (`vm-state.tgz`, `units.tgz` and an extracted copy; mode 0700; contains secrets; outside the repo). Verified: 1 account, 23 messages, 505,639 body bytes, all databases pass `PRAGMA integrity_check`. Old Restic snapshots (7 daily, latest 2026-11-29T21:00:57Z) remain in R2 but need the Restic password that is inside the restore point.
- The old Python code stays in the repo until the Rust server replaces it; its tests and `make browser` fixtures are the contract (06).

## 2. Principles now
1. No shadow period and no Maddy rollback. Safety comes from tests, not from running two servers: the gates in 06 (differential tests against Maddy run on the workstation, `kill -9` crash tests, conformance, fuzzing, client matrix) must pass before the first deployment.
2. Mail is down until then. Section 6 lists optional stopgaps the owner can choose.
3. Every change on the VM, DNS, Cloudflare or Brevo is still approved by the owner before it is made, and its rollback is "stop the service and restore the previous release" (not Maddy).
4. $0 cost: one VM, no new resources, egress under 1 GB per month.
5. The secrets in the restore point are the owner's source for the Brevo, Cloudflare and R2 credentials the new server needs; the copy is kept until the owner deletes it, and is never printed or committed.

## 3. Reference for tests (replaces the shadow comparison)
- The differential harness (06 section 6) runs real Maddy 0.9.6 in a container **on the workstation** (the repo's existing real-Maddy fixtures already do this) and compares it with the Rust server on the same corpus. The production data is in the restore point: the importer is tested against the extracted copy of `imapsql.db` and the 23 message files.
- Real-sender and real-client checks happen at the first deployment (section 5), with the owner present and approving.

## 4. Data import and format changes
1. **4.1 Accounts, folders, messages, flags, UIDs:** from the restore point's `imapsql.db` (go-imap-sql schema v6) and `messages/<extKey>` bodies. UIDs and UIDVALIDITY are kept so clients do not resync. Folders: INBOX, Sent, Trash, Junk, Drafts, Archive. The importer is idempotent and read-only on its input.
2. **4.2 Password (D-142):** not imported. The owner sets a new password for the account at first start (through `mailadmin bootstrap`) and re-enters it in the clients once.
3. **4.3 Dashboard state (D-146):** not imported. The owner enrols fresh with `mailadmin bootstrap` (new password, new TOTP, new recovery codes); the old `admin_data.db` stays only in the restore point.
4. **4.4 Deleted-mailbox archives (D-146):** the 20 old recovery records are dropped; the delete-with-retention and restore feature of the new app starts empty.
5. **4.5 TLS:** the new server requests its own certificate by ACME DNS-01 at first start (staging first, then production); the old certificate files in the restore point are not reused. Let's Encrypt's rate limits are checked before the production request.
6. **4.6 Cloudflare:** the Worker `mail-admin-incoming` and the Email Routing rules still exist in Cloudflare. The apex stays in `cloudflare` mode (04-DOMAINS); the Worker is updated to the full-address table at deployment. Cloudflare changes are made only after the owner approves each one.

## 5. First deployment (stage R6) and acceptance (R7)
Preconditions: the stage gates R0 to R5 passed (06 section 7); the release binary is built and its SHA-256 recorded; `deploy.sh` and `rollback.sh` tested on the workstation sandbox; the owner approves the date.
1. **Prepare the host (once):** create the `mailadmin` user and directories, install `mailadmin.service` (sandboxed, 02 section 9), place `config.toml` and the secrets (the owner supplies or approves each credential from the restore point: Brevo key, Cloudflare token scoped for DNS and Email Routing, R2 key for the native backup, backup password).
2. **Dry start on the real VM, loopback only:** start the service with the listeners on alternate ports bound to localhost; run the self-test (`mailadmin check-config`, import of the restore-point data, IMAP and SMTP sessions through an SSH tunnel, dashboard sign-in through the tunnel, native backup to R2 and a restore into a scratch directory). No DNS or firewall change.
3. **Go live (T3):** switch the listeners to the real ports 25, 587, 993, 443 (the firewall already allows them); the app requests the production certificate; the boot DNS task points `mail.rsalehin24.me` at the current IP.
4. **Acceptance with the owner present:** mail in from Gmail and Outlook.com through Cloudflare routing; mail out through Brevo; the five clients in the matrix; backup run; dashboard pages; monitor alerts; `systemd-analyze security`; memory and disk against the targets in 02. Results are recorded in `docs/plan/` and `STATE.md`.
5. **Rollback (no Maddy):** `rollback.sh` flips to the previous release or stops the service; data is protected by the native backup and by the restore point. If the whole VM state is lost: reinstall the unit and the binary and restore from the native backup (restore test passed in R5).
6. **Subdomains:** after acceptance, the per-subdomain checklist in 04-DOMAINS section 6 (Cloudflare DNS, Brevo) is done for `library` then `cloud`, each with its own approvals and a live test.

## 6. Incoming mail while the server is down (D-146)
The owner dismissed the stopgap: no Cloudflare change is made, mail to Cloudflare-routed addresses fails until the first deployment. The option (a reversible Cloudflare Email Routing rule forwarding the account address to Gmail) stays available if the owner asks later.

## 7. Backups and restore under the new design
1. The new server's native backup (02 section 11) runs at 03:00 Asia/Dhaka to R2 under a new prefix, 7 daily snapshots, verified by a sampled restore; weekly full restore into a scratch directory with a throwaway server.
2. Until the new server exists, the restore point on the workstation is the only copy of the data besides the old Restic snapshots in R2. The owner should keep it safe (it holds secrets); a copy on encrypted external storage is advised.
3. The old Restic snapshots are kept in R2 until the first native restore has passed twice; deleting them needs the owner's approval.

## 8. What the owner approves and when
| When | Approval (AskUserQuestion) |
|---|---|
| Before R0 | Plan documents, crate set, tools (10-OPEN-DECISIONS) |
| Before the first deployment | Date, the credentials placed on the VM, Cloudflare Worker change, production certificate request |
| Per subdomain | Each DNS and Brevo step, each live test mail |
| After acceptance | Deleting the old Restic snapshots and the restore point |

## 9. Risks
| Risk | Mitigation |
|---|---|
| No second server to fall back on | The native backup and its restore test (R5); previous release kept for `rollback.sh`; the restore point |
| Mail down for months | The first deployment does not wait for subdomains; stages are ordered to bring mail back as early as possible |
| The restore point holds secrets and the only plaintext copy of the data | Mode 0700, outside the repo, never printed; the owner keeps a copy on encrypted storage |
| ACME rate limits at first start | Staging first; the production request only after the staging run passes |
| Client resync | UIDs and UIDVALIDITY preserved by the importer; tested in the client matrix |
