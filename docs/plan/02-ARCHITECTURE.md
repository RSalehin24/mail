# 02 Architecture

Status: Approved (2026-12-01, D-147)
Inputs: 00-INVENTORY (live facts), 03-PROTOCOLS, 04-DOMAINS, 07-SECURITY. Crate choices are not fixed here: they come from 05-DEPENDENCIES and each needs owner approval.

## 1. Shape: one application
One binary, `mailadmin`, one release artifact (a static executable plus one systemd unit), one config file, one data directory. It runs directly on the host: no Docker, no container runtime, no Maddy, no Python, no Restic on the server (owner requirement, D-144). It replaces Maddy, the Python dashboard, the root helper workers and most systemd timers.

```
                        +---------------- mailadmin (one process, one uid) ----------------+
 internet ──25──▶ smtp_in ─┐                                                                |
 clients  ─587──▶ submission┼▶ policy (SPF/DKIM/DMARC, limits) ─▶ store ◀── imap ◀── 993 ◀──┤
 browser  ─443──▶ web (API + embedded UI, sessions, TLS) ─▶ domains, accounts, queue admin  |
                        |        store: SQLite index + message files (Maildir-like)         |
                        |        queue: SQLite + files ─▶ relay client ─▶ Brevo :587        |
                        |        tasks: ACME, DNS checks, monitors, backup, retention,      |
                        |               alert mail, boot-time DNS update                    |
                        +-------------------------------------------------------------------+
  host: a minimal Ubuntu (systemd, sshd, the Google guest agent, time sync), nothing else; Cloudflare (DNS, Worker), R2
```

## 2. Modules (Cargo workspace; names are proposals)
| Crate / module | Responsibility | Depends on |
|---|---|---|
| `core` | types (Address, Domain, MessageId), config, errors, clock trait, `Secret<T>` | none |
| `store` | accounts, folders, UIDs, flags, message files, quotas, import from Maddy | core |
| `queue` | outbound queue, retry schedule, bounce generation | core, store |
| `smtp` | protocol state machine (inbound 25 and submission 587), no I/O of its own | core |
| `imap` | protocol parser and session state machine, no I/O of its own | core |
| `mime` | header and structure parsing for BODYSTRUCTURE, ENVELOPE, SEARCH | core |
| `auth` | password hashing, throttling, SPF/DKIM/DMARC evaluation | core |
| `net` | listeners, TLS, connection limits, timeouts, glue between protocol machines and `store` | all above |
| `web` | HTTP API (same routes as the old backend), sessions, TOTP, static UI | core, store, queue |
| `tasks` | scheduled work: ACME, DNS checks, monitors, backups, retention, alerts | store, queue, web |
| `app` | `main`: config load, wiring, subcommands (`serve`, `bootstrap`, `recover`, `import`, `check-config`, `restore`) | all |
Protocol crates are pure (bytes in, events out) so they can be fuzzed and unit-tested without sockets. `net` owns all I/O (dependency inversion: the state machines depend on traits for storage and DNS, injected at start). The whole workspace is `#![forbid(unsafe_code)]`.

## 3. Concurrency model
- A multithreaded async runtime with a small worker pool (2 threads on the e2-micro's 2 shared vCPUs); blocking work (SQLite, fsync, Argon2id, file I/O) runs on a bounded blocking pool (4 threads).
- One writer task owns the SQLite write connection (serialised writes, group commit); readers use a small read-connection pool. WAL mode.
- Every connection has: a state machine, a deadline timer, a byte budget, and a semaphore permit. Global and per-IP permits are in section 6 of 03-PROTOCOLS.
- IMAP IDLE and push use an in-process broadcast per account (a counter plus a notify), not polling.
- Shutdown: stop accepting, finish in-flight commands (30 s), flush the queue state, checkpoint WAL, exit. `SIGTERM` from systemd is the only path used (`TimeoutStopSec=45`).

## 4. Storage
### 4.1 Layout on the data volume (`/data`)
```
/data/mailadmin.db            SQLite (WAL): everything except message bodies
/data/mail/<account-id>/<random-name>   one file per message (RFC 5322 bytes, unchanged)
/data/mail/tmp/               files being written
/data/queue/<queue-id>        outbound messages awaiting relay
/data/archive/                deleted mailboxes kept for the retention period (encrypted)
/data/tls/                    ACME account key, certificate, key (0600)
/data/backup-staging/         consistent copies for the backup run
```
The body of a message is one immutable file (bytes exactly as received plus our trace headers). It is never rewritten: flags and folders live in the index, so a crash cannot corrupt a message, and a body can be restored or checked by hash.

### 4.2 SQLite schema (one database, one migration chain)
Merged from `admin_data.db`, the helper `state.db` and Maddy's `imapsql.db`/`credentials.db` (00-INVENTORY part A section 10 and part C). Tables, grouped:
- **Mail:** `domains` (04-DOMAINS), `accounts(address, domain, password_hash, created, status, display_name, notes, outbound_test)`, `folders(account_id, name, uidvalidity, uidnext, special_use, subscribed)`, `messages(account_id, folder_id, uid, file, size, internal_date, flags, header_cache, bodystructure_cache, sha256)`, `keywords`.
- **Queue:** `queue(id, sender, recipient, file, attempts, next_attempt, state, last_error)`, `delivery_log(id, ts, direction, domain, result)` (rolling, no addresses beyond the domain at info level).
- **Admin and security:** the old `admin_auth`, `sessions`, `auth_challenges`, `otp_codes`, `auth_rate_limits`, `recovery_codes`, `audit_logs`, `security_preferences`, `installation`, `relay_settings`, `relay_tests` with their current columns (00-INVENTORY) so the frontend contract and the imported data stay valid.
- **Lifecycle:** `recovery_records` (deleted-mailbox archives, expiry), `forwarding_rules`, `backup_jobs`, `snapshots`, `monitor_state`, `alerts`.
- `schema_migrations(version, applied)`; forward-only migrations in the binary; a downgrade is a restore.
Pragmas: `journal_mode=WAL`, `synchronous=FULL` (mail durability beats speed; the volume is tiny), `foreign_keys=ON`, `busy_timeout=5000`, `wal_autocheckpoint` tuned so the WAL stays under 16 MiB.

### 4.3 Crash safety (the rule: never lose accepted mail)
Delivery sequence for each accepted message, in this order:
1. Write the bytes to `mail/tmp/` (`O_EXCL`), `fsync` the file.
2. `rename` into the account directory, `fsync` the directories.
3. In one SQLite transaction: insert the `messages` row, bump `uidnext` and counters (durable because `synchronous=FULL`).
4. Only then reply `250`.
Recovery at start: files without a row are deleted (they were never acknowledged, so the sender retries; adopting them would store the message twice), rows without a file are kept and reported for restore, `tmp/` is emptied (corrected 2026-12-01, D-154). The outbound queue uses the same sequence before the `250` of submission. `kill -9` at any point leaves either nothing (sender retries) or a complete message (never a half message, never a duplicate UID). The crash test in 06-TEST-STRATEGY section 5.1 proves it.

### 4.4 Import from Maddy
A read-only importer (source: the offline restore point, D-145) reads `imapsql.db` (go-imap-sql schema v6: users, mboxes, msgs, flags, extKeys, bodies in `messages/<extKey>`) (the password is not imported, D-142), and creates accounts, folders, UIDs, UIDVALIDITY, flags and message files with identical UIDs so clients do not resync. The password is set again at first start (D-142). The importer is rerunnable and idempotent (a message already imported, by hash and UID, is skipped). The dashboard state (`admin_data.db`: admin password hash, TOTP, recovery codes, relay settings, audit log) is imported as well; sessions are not (everyone signs in again).

## 5. Memory budget (VM: 952 MB total; the service is capped by systemd `MemoryMax=256M`; today Maddy plus the dashboard use 32 MiB, and removing Docker frees about 97 MiB more, section 13)
| Item | Budget |
|---|---|
| Runtime, code, TLS state | 25 MiB |
| SQLite page cache (shared) | 16 MiB (`cache_size`), mmap off |
| Connections: 50 SMTP + 60 IMAP at 256 KiB average steady state | 28 MiB |
| One large message in flight (streamed to disk, 1 MiB window) | 2 MiB per transfer, bounded by the SMTP limit |
| Argon2id: 1 concurrent hash at 19 MiB (OWASP minimum m=19 MiB, t=2, p=1; raise if time allows) | 19 MiB |
| Embedded UI assets (in the binary, mapped) | 3 MiB |
| Backup task (streams, no full copy) | 20 MiB |
| Headroom | rest of the 256 MiB limit |
Targets measured, not assumed: idle resident memory under 30 MiB, under load under 150 MiB (06-TEST-STRATEGY section 5.3). Today's measured use is 11.5 MiB (Maddy) plus 20.3 MiB (dashboard): the Rust app does not need to beat that, only stay in the same range. Disk: today 4.3 GB of 28 GB used; mail data is 0.5 MB.

## 6. Configuration and secrets
- One TOML file `/etc/mailadmin/config.toml` (read-only mount): hostnames, primary domain, listener addresses, limits, relay host and port, retention, paths. No secrets in it.
- One secrets file `/etc/mailadmin/secrets.toml` (0600, separate mount): Brevo login and key, Cloudflare tokens, R2 keys, backup repository password. Loaded once, wrapped in `Secret<T>`. Everything else the owner changes in the UI (relay settings, retention policy) lives in the database, as today.
- `mailadmin check-config` validates both files and refuses unknown keys (fail fast).
- Environment variables are not used for secrets (the old compose passed the Cloudflare token as an environment variable; that goes away). Secrets reach the process through systemd credentials (`LoadCredential=`), so they are not in the environment or on the command line.

## 7. Logging and observability
- Structured JSON lines to stdout, collected by journald (size-capped with `SystemMaxUse`, `MaxRetentionSec`); fixed fields: `ts, level, component, event, conn_id, account_domain, result, duration_ms`. No bodies, passwords, tokens or full addresses at info level.
- `/api/telemetry` and the existing History pages keep their current shapes (00-INVENTORY part A section 7), fed from `delivery_log` and counters in the database.
- The monitor tasks replace the monitor, independent-monitor and TLS-observation timers (5 min, 15 min, 2 min today), and send the same alert mails through the relay (alerts go straight to Brevo from the app, as today).

## 8. What happens to each old component
| Old component | New home |
|---|---|
| Maddy (SMTP, submission, IMAP, queue, ACME) | `smtp`, `imap`, `queue`, `net`, `tasks::acme` |
| FastAPI dashboard, sessions, TOTP, OTP mail | `web`, `auth` |
| helper (create, delete, restore, forwarding, relay config) | functions in `store` and `web`, plain database transactions |
| host workers (backup, backup-control, recovery, restart, monitors) | `tasks` |
| awk From check, inotify launcher, relay include, safe-apply | native header check, in-memory relay config |
| Cloudflare Worker `mail-admin-incoming` | kept for `cloudflare` mode (04-DOMAINS), updated to key by full address |
| DNS update on boot (`mail-admin-dns-update.service`) | a boot task inside the app (runs at service start, retries 5 times 15 s apart as today); no separate unit and no Python (D-144) |
| Docker, containerd, compose, images | removed from the server; the host runs the binary under systemd (D-144) |
| Restic to R2 | replaced by a native Rust backup task (D-142, section 11) |

## 9. Image, deployment and rollback
- Build: on the workstation, a static `x86_64-unknown-linux-musl` release binary (builder container used only on the workstation, never on the VM); the frontend is built first and embedded (01-FRONTEND section 7). Release artifact: `mailadmin-<version>-x86_64` plus its SHA-256 and the unit file; target 15 to 25 MB.
- Layout on the server: `/opt/mailadmin/releases/<version>/mailadmin`, symlink `/opt/mailadmin/current`, config `/etc/mailadmin/`, data `/var/lib/mailadmin/`. One systemd unit `mailadmin.service`: dedicated user `mailadmin` (no shell, no login), `AmbientCapabilities=CAP_NET_BIND_SERVICE` and `CapabilityBoundingSet=CAP_NET_BIND_SERVICE` (ports 25, 587, 993, 443), `NoNewPrivileges=yes`, `ProtectSystem=strict`, `ProtectHome=yes`, `PrivateTmp=yes`, `PrivateDevices=yes`, `ProtectKernel*=yes`, `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`, `SystemCallFilter=@system-service`, `ReadWritePaths=/var/lib/mailadmin`, `MemoryMax=256M`, `TasksMax=256`, `LoadCredential=` for secrets, `Restart=on-failure`. This gives the same isolation the containers gave today, without a container runtime. A loopback dry start on alternate ports precedes going live (08-MIGRATION section 5).
- Releases keep the current discipline: a version directory per release, `deploy.sh` (upload, verify SHA-256, `mailadmin check-config`, flip the symlink, restart, health check) and `rollback.sh` (flip the symlink back); tier gates (T3 for anything touching the mail path). The previous two release directories are kept.
- Process supervision is systemd (`Restart=on-failure`, `RestartSec=2`); the application exits on any unrecoverable error rather than limping.

## 11. Native backup (D-142)
Why this is cheap here: message files are immutable, so each is a natural content-addressed object; only the SQLite database changes daily.
1. **Capture:** SQLite online backup of `mailadmin.db` to a staging file; the message, archive and TLS directories are listed (the live volume keeps serving; a message file never changes after rename).
2. **Format:** a snapshot = a manifest (JSON: snapshot id, time, file list with SHA-256, sizes, the app version and schema version) plus objects `data/<sha256>`. Objects are split at 4 MiB for the database file only, each encrypted with AES-256-GCM (or ChaCha20-Poly1305) from the crypto provider already in the binary, nonce = random 96 bit, key derived from the backup password with a key-derivation function (Argon2id, already in the binary); the manifest is encrypted the same way. Objects already present in R2 are skipped (dedup), so a normal day uploads the new messages and the changed database only (today 43,967 bytes added per snapshot).
3. **Transport:** an S3-compatible client with SigV4 signing (HMAC-SHA256 from the crypto provider) over the HTTP client already in the tree: PUT, GET, HEAD, LIST, DELETE with retries and timeouts; against R2 only. Memory: streams objects, never the whole snapshot.
4. **Retention:** one verified snapshot per Dhaka day, 7 kept (as today); objects no snapshot references are deleted after the retention check; bucket cap 2 GiB and archive cap 512 MiB enforced before upload (as `deployment.json` today).
5. **Verify and restore:** after each run, the manifest is re-read and a random sample of objects is downloaded and checked (decrypt, hash); once a week a full restore into a scratch directory starts a throwaway server and runs a smoke test (this keeps the `restore_passed` gate that blocks permanent deletion). Restore command: `mailadmin restore <snapshot>`; works on a blank VM given the backup password and R2 credentials.
6. **Keys:** the backup password and R2 key are in `secrets.toml`; losing the backup password loses the backups (documented in the runbook, with an offline copy kept by the owner).
7. **Risks:** a new format has no outside tooling to rescue data if our code is wrong; mitigations are the format spec in the repo, a small independent Python reader in `tools/` (used by the restore test), and keeping the old Restic snapshots until the first native restore has passed twice.

## 12. Risks specific to this architecture
| Risk | Mitigation |
|---|---|
| One process failing takes down mail and UI together | systemd restarts it in seconds; crash safety (4.3); the queue and the store are durable; monitors run independently (the Google Cloud uptime check stays) |
| SQLite as the only database | WAL, `synchronous=FULL`, daily backup with a restore test, integrity check task weekly |
| IMAP complexity | Subset in 03-PROTOCOLS, conformance tests, staged client matrix |
| Own TLS and ACME code | Use a proven ACME crate and rustls; always test on the Let's Encrypt staging server; the production certificate is requested only after the staging run passes |

## 13. A clean server (D-144, done 2026-12-01 under D-145)
Owner requirement: the server runs only the application, with no unrequired packages or libraries (no Maddy, no Docker), so usage stays as low as possible.
1. **Before (read-only check, 2026-12-01):** Ubuntu 26.04.1 LTS, 397 packages, 325 MB used, Docker stack about 97 MB resident, Python dashboard 22.7 MB, Maddy 20.5 MB, 4.3 GB of disk used.
2. **Done on 2026-12-01 (D-145):** containers, images, Docker and containerd packages, their apt source, Maddy, the dashboard, every `mail-admin-*` unit and timer and their files, and the unrequired packages (apport, pollinate, ssh-import-id, ubuntu-drivers-common, update-notifier-common, update-manager-core, ubuntu-release-upgrader-core, unminimize; autoremove also took git and pciutils) were removed after an offline restore point. **After:** 339 packages, 284 MB used (page cache not yet settled, no reboot yet), 2.9 GB of disk, only SSH and the resolver stub listening, no failed units.
3. **What stays (the minimum a GCP VM needs):** the kernel, systemd (journald, networkd, resolved, udev, logind), sshd, the Google guest agent and startup scripts, time sync (chrony), AppArmor, cloud-init, `unattended-upgrades`, Python 3 as the base-system dependency of cloud-init and unattended-upgrades (not ours), and later the one `mailadmin` service.
4. **Second pass (R8, tree 9.6):** measure idle memory after a reboot, then remove only what the numbers justify (candidates: rsyslog duplicating journald, ubuntu-pro-client, networkd-dispatcher, console and keyboard setup, nvmf units; cap journald). The owner approves the list.
5. **Consequence:** the server has no container runtime and no Maddy. The workstation keeps Docker for the musl build and the real-Maddy test reference only.
