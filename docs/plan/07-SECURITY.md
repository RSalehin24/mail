# 07 Security

Status: Approved (2026-12-01, D-148)
Depends on: 02-ARCHITECTURE (modules), 03-PROTOCOLS (limits), 05-DEPENDENCIES (crates).

One application means one process holds the mail, the web UI and the secrets. That is simpler to operate and a larger blast radius if it is breached, so the design cuts privilege inside and around the process instead of relying on separate daemons.

## 1. What we protect
| Asset | Why it matters |
|---|---|
| Mail content (Maildir, SQLite index) | Privacy of the live mailboxes (1 account today, more later) |
| Account credentials (password hashes, TOTP seeds) | Mailbox takeover, sending as the domain |
| Cloudflare token (DNS-01, Email Routing), Brevo key, R2 and backup-password keys | DNS takeover, mail relay abuse, backup access |
| Domain reputation (SPF/DKIM/DMARC alignment, Brevo account) | Deliverability |
| The VM itself and its $0 budget | Free-tier limits, egress under 1 GB per month |

## 2. Attackers and entry points
1. **1.1 Anonymous internet client** on 25, 587, 993, 443. Reaches every parser before authentication: SMTP commands, TLS handshake, MIME (headers, boundaries, encodings), HTTP requests.
2. **1.2 Authenticated mailbox user** on 587 and 993: spoofing From, relay abuse, resource exhaustion, IMAP edge cases (literals, huge sequence sets, deep search trees).
3. **1.3 Remote sender with a hostile message**: MIME bombs, deep nesting, huge headers, UTF-8 and encoding tricks, malformed DKIM/SPF records and DNS answers (DNS responses are untrusted input too).
4. **1.4 Dashboard attacker**: credential stuffing, session theft, CSRF, XSS through message-derived data shown in the UI (subjects, addresses in history).
5. **1.5 Supply chain**: a compromised crate or a build-time download.
6. **1.6 Local attacker** with a foothold on the VM or a stolen backup.

Out of scope: a hostile Google Cloud project owner, physical access to the cloud host.

## 3. Controls
### 3.1 Language and code
- Memory-safe Rust. `#![forbid(unsafe_code)]` in every crate of our workspace; CI fails on any `unsafe` block we write. Dependencies with `unsafe` are listed in 05-DEPENDENCIES and kept to the minimum (TLS provider, SQLite binding).
- Parsers return typed errors, never panic on input: `clippy::unwrap_used`, `expect_used`, `indexing_slicing` and `panic` are denied outside tests. A panic in a connection task is caught per task and drops only that connection.
- Every external input is bounded before it is parsed: line length, literal size, header count, MIME depth, recipient count, message size (limits in 03-PROTOCOLS section 8).

### 3.2 Protocol and authentication
- Port 25 accepts mail only for domains in the domain table; no open relay (no relay for unauthenticated clients, ever). 587 and 993 require TLS 1.2 or later before any credential is read; AUTH is refused in clear text.
- Passwords stored as Argon2id (parameters tuned to the e2-micro, about 64 MiB at most per hash and a global limit of one concurrent hash on the web path and two on the mail path); Maddy's bcrypt hashes imported as they are and re-hashed to Argon2id on the first successful login.
- Per-IP and per-account throttling with exponential back-off for failed logins on 587, 993 and the dashboard; temporary lockout is time-based (no permanent lock that an attacker can trigger against the owner).
- From must match the authenticated login (or an address the account owns); one account cannot send as another.
- SPF, DKIM and DMARC verified on inbound; the policy decision is logged with the reason. Forwarded mail through Cloudflare is evaluated with its ARC or SRS handling (decided in 03-PROTOCOLS section 4).
- Outbound goes only through the configured relay (Brevo) over verified TLS; certificate verification is never disabled.

### 3.3 Dashboard and web
- Same sign-in model as today (password plus TOTP or email code), session cookie `HttpOnly`, `Secure`, `SameSite=Strict`, server-side session records with expiry and revoke; CSRF token on every state change plus the existing "confirmed" and "recent" re-authentication guards (inventory in 00-INVENTORY).
- Strict headers on all responses: CSP without inline scripts (the built frontend assets are hashed), `X-Content-Type-Options`, `Referrer-Policy: no-referrer`, `Frame-Options: DENY`, HSTS.
- The dashboard never renders message bodies; subjects and addresses in history are escaped by React; API responses are JSON only.
- The dashboard listens on 443 only (same as today); the control API is not exposed on any other port.

### 3.4 Secrets
- Secrets live in one root-owned file outside the image (mode 0600), read at start; never in the SQLite database, logs, error messages or API responses. Redaction wrapper types (`Secret<T>`) whose `Debug` and `Display` print `***`.
- Cloudflare token scoped to the minimum: DNS edit for the zone (DNS-01 and the boot IP update) and Email Routing for the subdomain work; no account-level scope. Brevo key limited to SMTP. R2 key limited to the one bucket. Temporary tokens are deleted when their task ends.
- Backups are encrypted client-side before they leave the VM (native backup format, 02 section 11, D-142).

### 3.5 Process and host
- One systemd service `mailadmin.service` on a minimal host (no container runtime, D-144): dedicated user without shell, only `CAP_NET_BIND_SERVICE` (ports 25, 443, 587, 993 are below 1024), `NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`, `PrivateDevices`, `ProtectKernelTunables/Modules/Logs`, `RestrictAddressFamilies`, `SystemCallFilter=@system-service`, writable path only `/var/lib/mailadmin`, `MemoryMax=256M`, `TasksMax`, `Restart=on-failure`. `systemd-analyze security mailadmin` must score in the OK range (target exposure under 2.5) and the score is recorded at each release.
- No shell, interpreter or package manager is needed for the application to run. The host keeps only what a GCP VM needs (02 section 13); every package removed is one less thing to patch and one less thing an attacker can use. The binary is static (musl) with the CA bundle compiled in.
- No privileged helper. The application runs unprivileged; root-only jobs (OS security updates through `unattended-upgrades`) are the only root activity on the host. The boot-time DNS update is a task inside the app (no separate unit).

### 3.6 Supply chain and updates
- Few, well-known crates (budget in 05-DEPENDENCIES). `Cargo.lock` is committed and never hand-edited; `cargo deny` (licences, advisories, duplicate versions, sources) and `cargo audit` run in `make rust-check` and before each release.
- Reproducible-style builds: pinned toolchain (`rust-toolchain.toml`), `--locked`, `--frozen` in CI, build in a container with a fixed base image digest.
- Update policy: security advisories for any dependency are triaged within 2 days; a patched release goes through the same tier gate as any change (T3 for the mail path). Rust toolchain and base image are bumped at least every quarter.
- Every new crate needs owner approval and a D- entry (CLAUDE.md hard rule).

### 3.7 Logging, monitoring, abuse response
- Structured logs with a fixed schema; no message content, passwords, tokens or full email addresses at info level (domain and a hashed local part). Log retention as today (see 00-INVENTORY).
- Alert mail on: repeated login failures, outbound queue growth, relay rejection, certificate renewal failure, backup failure, disk above 80%.
- A kill switch: one config flag stops outbound relay (queue holds) without stopping inbound.

## 4. Testing the controls
- Fuzz targets for every parser (SMTP command lines, MIME, IMAP commands and literals, DKIM and SPF record parsing, HTTP request bodies) with `cargo-fuzz`, a corpus kept in the repo, and a time-boxed run (30 minutes) before each stage gate; details in 06-TEST-STRATEGY.
- Negative tests: open-relay probe, From spoofing, oversize input, slow-loris, pipelining abuse, TLS downgrade, STARTTLS command injection (plaintext injected after STARTTLS must be discarded), credential stuffing throttle.
- External checks before cutover: a TLS scan (testssl.sh or Qualys on 443/993/587/25), an open-relay test, a DKIM/SPF/DMARC check by a third-party tester.

## 5. Threat table (summary)
| ID | Threat | Control | Test |
|---|---|---|---|
| T-1 | Parser crash or memory corruption from a crafted message | Rust, no `unsafe`, bounds, fuzzing | fuzz + panic-safety test |
| T-2 | Resource exhaustion on a 952 MB VM | per-connection and global limits, memory cap, bounded queues | load test, limit tests |
| T-3 | Open relay or From spoofing | auth rules in 3.2 | negative tests |
| T-4 | Credential theft or stuffing | Argon2id, throttling, TOTP, TLS only | throttle tests |
| T-5 | XSS or CSRF in the dashboard | CSP, escaping, CSRF token, re-auth guards | browser tests (`make browser`) |
| T-6 | Secret leak through logs or errors | redaction types, log review | grep test on log output |
| T-7 | Malicious dependency | cargo deny/audit, lockfile, few crates | CI gate |
| T-8 | Mail loss | fsync before 250, crash-safe queue | `kill -9` tests |
| T-9 | Cost overrun | memory and egress limits, no new cloud resources | budget alert stays at $0.01 |

## 6. Open questions for the owner
Listed in 10-OPEN-DECISIONS (Argon2id parameters, whether to publish a `security.txt`).
