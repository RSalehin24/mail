# 05 Dependencies

Status: Approved for R0 (D-148) and R1 to R3 (D-153); the sets for R4 onwards are Draft

Written 2026-12-01. Part of the rewrite plan (`PLAN-TREE.md`, `STATE.md`). Approvals are recorded in DECISIONS (D-148, D-153); anything else needs an owner decision and a D- entry before it is added (CLAUDE.md hard rule). Nothing was installed, added or built to produce this file.

> **Owner decisions after this research (D-142, 2026-12-01):** native Rust backup instead of Restic (the Restic recommendation in section 21 is superseded; the native design is in 02 section 11 and adds an S3 SigV4 client and a chunk format written by us, no new crate); Maddy password hashes are not imported (the `bcrypt` crate is not needed); the Stalwart spike is skipped and D-137 stands. Owner requirement (D-144): no Docker and no unrequired packages on the server; the application is a static musl binary under systemd. Docker stays only on the workstation as the musl builder (Q1 route (a)), so Q1 does not install anything on the server. Settled since: Q1 (builder container), Q3 (aws-lc-rs), Q4 (alpha imap-codec) and Q5 (mail-parser unsafe) by D-148 and D-153. Q7 (axum), the ACME, HTTP-client and HTTP crates and Q8 (no cargo-vet) by D-190. Open: Q10, Q11 (10-OPEN-DECISIONS). The builder image is `rust:1.100.1-alpine@sha256:1516edc7c08f794dd10cb88f2d23e07d1b95867cd381c1c2178030918166d391` (verified in R0). D-156 (later): nothing is imported from the old system, so no importer or `bcrypt` is needed anywhere below. D-155: `cargo audit` 0.23.0 is used alongside `cargo deny` (Q8); the runtime is multithreaded with two workers (`rt-multi-thread` and `signal` approved), which supersedes the single-thread recommendation in section 2. Text below that mentions a 400 MiB container limit, a `scratch` image or a shadow stage predates D-144 and D-145: the service cap is 256 MiB under systemd.

> **D-163 and D-167 (2026-12-01):** `imap-codec`, `imap-types` and `imap-next` (and with them `chrono`, nom and their `base64`) are no longer used: the IMAP parser, response encoder and framing are our own code in `crates/imap`, with strict base64 in `core`. Text below that recommends or counts those crates is superseded.

## 1. Method, constraints and how to read the tables

### 1.1 What was checked
- Facts for every crate were read from the crates.io API on 2026-12-01 (latest stable version, release date, total and recent downloads, licence, MSRV, source size, repository, number of releases). Prereleases are marked as such.
- `unsafe` presence: the source archive of the latest version was downloaded from static.crates.io into a scratch folder and searched with `grep`. The number in the tables is the count of non-comment lines containing the word `unsafe` in `src/`, plus whether the crate declares `#![forbid(unsafe_code)]`. It is an indicator only (it counts tests, `unsafe impl` and FFI declarations), not an audit.
- Maintenance status combines the release date with the last upstream commit date from the GitHub API where it was available.
- Direct (non-optional, normal) dependencies of the main candidates were read from the crates.io dependencies endpoint. Feature flags were read from the same API.
- Compile-time and binary-size impact is an estimate (S, M, L) derived from source size, `unsafe`/C content and dependency count. It was not measured. Section 27 makes the real measurement the first R0 task.
- Upstream Maddy hash format was read from the Maddy source on GitHub (section 7.3), because `docs/maddy-mail-server-docs.txt` does not describe it.

### 1.2 Constraints from the plan
- 952 MB RAM VM (e2-micro), container memory limit 400 MiB, resident memory under 150 MiB at load (06-TEST-STRATEGY).
- No `unsafe` in our code (`#![forbid(unsafe_code)]` in every workspace crate); dependencies that contain `unsafe` are listed and kept to the minimum (07-SECURITY).
- Static musl binary in a `scratch` or distroless image (07-SECURITY).
- Live data is tiny (1 account, 23 messages, per the coordinator). The design therefore favours simplicity and few crates over throughput. Pools, caches, thread-per-core runtimes, search indexes and SIMD speed are not needed.
- Outbound mail goes through the Brevo relay (03-PROTOCOLS section 3). The server does not deliver to remote MX hosts directly in the first release, so there is no MTA-STS/DANE client and no outbound DKIM signing.

### 1.3 Workstation facts relevant to the build (read-only)
- `rustc 1.100.1`, `cargo 1.100.1` (Arch package). No `rustup`, so no nightly toolchain and no extra targets are installed. Only `x86_64-unknown-linux-gnu` is present in the sysroot.
- No `musl-gcc`, no `cmake`, no `zig`. `gcc`, `clang` and `docker` are present. A static musl build therefore needs either a container builder image or new system packages. Both need approval (question Q1).
- `cargo-deny 0.22.0` is already installed in `~/.cargo/bin`. `cargo-vet`, `cargo-geiger` and `cargo-audit` are not.

## 2. Async runtime

### 2.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Pros / cons |
|---|---|---|---|---|---|---|
| tokio | 1.54.1 | 2026-10-21 | MIT | Very active, 1.27 billion downloads, MSRV 1.85 | M (source 960 KB, feature-gated) | De facto standard. Every candidate crate below (hyper, rustls glue, hickory, mail-auth, instant-acme, imap-next) targets it. Contains `unsafe` (1,066 lines, unavoidable for a runtime). |
| smol | 2.0.2 | 2024-09-07 | Apache-2.0 OR MIT | Maintained but quiet; `forbid(unsafe_code)` in the facade crate only | S | Small, but none of the protocol crates support it. Would force our own glue for TLS, HTTP and DNS. |
| async-std | 1.13.2 | 2025-08-15 | Apache-2.0 OR MIT | Deprecated in favour of smol (crates.io description) | - | Reject. |
| glommio | 0.9.0 | 2024-03-25 | Apache-2.0 OR MIT | Stale, io_uring, thread per core | L | Reject: wrong fit for a 1 vCPU VM, no ecosystem. |
| monoio | 0.2.4 | 2024-08-20 | MIT OR Apache-2.0 | Quiet, io_uring | L | Reject, same reasons. |
| std threads, blocking I/O | - | - | - | - | none | Possible for a 1-account server, but IMAP IDLE, ACME timers and the HTTP stack all want async; the crates we need are async. Reject. |

### 2.2 Recommendation
**tokio 1.54.1**, `default-features = false`, features `rt`, `net`, `io-util`, `time`, `sync`, `signal`, `macros`, `fs` (add `rt-multi-thread` only if the R0 measurement shows a benefit; the VM has one shared vCPU, so a `current_thread` runtime plus `spawn_blocking` for SQLite and Argon2 is the default proposal).

### 2.3 Fallback
None worth carrying. If tokio were rejected, the project would change from "reuse the protocol crates" to "write everything", which is outside the plan.

## 3. TLS and crypto provider

### 3.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Pros / cons |
|---|---|---|---|---|---|---|
| rustls | 0.23.46 (a 0.24 development version also exists, ignore) | 2026-10-14 | Apache-2.0 OR ISC OR MIT | Very active, 1.19 billion downloads, MSRV 1.71, 1 `unsafe` line in `src/` | M | Memory-safe TLS 1.2/1.3, no OpenSSL. Direct deps: once_cell, rustls-pki-types, rustls-webpki, subtle, zeroize. Needs a crypto provider. |
| tokio-rustls | 0.26.6 | 2026-09-28 | MIT OR Apache-2.0 | Active | S (2,328 lines) | Async acceptor/connector over tokio. Needed for STARTTLS upgrade on 25/587 and implicit TLS on 993/443. |
| native-tls / openssl | - | - | - | - | L | Reject: C library, dynamic linking, hurts static musl. |
| rustls-pemfile | 2.2.0 | 2024-09-30 | Apache-2.0 OR ISC OR MIT | Stale (superseded by `rustls-pki-types` PEM parsing, which is already a rustls dependency) | S | Reject: use the PEM support in rustls-pki-types. |
| rustls-pki-types | 1.16.0 | 2026-11-10 | MIT OR Apache-2.0 | Active | S | Pulled in anyway. |
| webpki-roots | 1.0.12 | 2026-11-10 | CDLA-Permissive-2.0 | Active | S (195 KB data) | Mozilla roots compiled into the binary: needed for outbound TLS (Brevo, Cloudflare, Let's Encrypt) in a `scratch` image. Licence must be allowed in `deny.toml`. |
| rustls-platform-verifier / rustls-native-certs | 0.7.1 / 0.8.5 | 2026-09 / 2026-10 | MIT OR Apache-2.0 / Apache-2.0 OR ISC OR MIT | Active | S | Read the system CA store, which a `scratch` image does not have. Several dependencies (mail-send, mail-auth, reqwest) use them by default; we turn them off. |

### 3.2 Crypto provider
| Provider | Version | Last release | Licence | Language | Static musl | Notes |
|---|---|---|---|---|---|---|
| aws-lc-rs | 1.19.0 | 2026-10-28 | ISC AND (Apache-2.0 OR ISC) | C (AWS-LC) with Rust wrapper; 381 `unsafe` lines; build needs only a C compiler on Linux (no CMake, Go or bindgen for the non-FIPS `aws-lc-sys`, per the aws-lc-rs build requirements page) | Supported; the FIPS bindings explicitly include `x86_64-unknown-linux-musl`, and the page lists musl as a normal Linux target | Default provider of rustls 0.23. Default or only supported backend of mail-auth (`aws-lc-rs` or pure-Rust `rust-crypto`), instant-acme (default), mail-send (default), tokio-rustls (default), reqwest (default). Largest build-time and binary-size cost of all items here (estimate L; the crate is 250 KB of Rust plus the bundled C library, which is not counted). |
| ring | 0.17.14 | 2025-03-11 (20 months ago; the upstream repository still receives commits, latest 2026-11-07) | Apache-2.0 AND ISC | C and assembly with Rust wrapper; 228 `unsafe` lines | Supported | Smaller than aws-lc-rs. Release cadence is slow. mail-auth has no `ring` feature, so choosing ring means two providers or giving up mail-auth DKIM crypto. |
| rustls-rustcrypto | 0.1.0-pre.0 (prerelease) | 2026-11-09 | MIT OR Apache-2.0 | Pure Rust (RustCrypto) | Trivially | Described by rustls as experimental. Reject for now; watch. This is the only route to "no C in the TLS stack". |
| Other third-party providers (boring, openssl, mbedtls, symcrypt, wolfcrypt, graviola) | - | - | - | C or non-musl | - | Listed on the rustls docs page; none meets "static, memory-safe, small". Not evaluated further. |

### 3.3 Recommendation
- **rustls 0.23.46 + tokio-rustls 0.26.6 + aws-lc-rs 1.19.0 as the single crypto provider**, TLS 1.2 and 1.3 only (matches 03-PROTOCOLS section 7). Reason: mail-auth (needed for DKIM) supports only aws-lc-rs or a pure-Rust RSA/Ed25519 stack, so ring would not remove aws-lc; one provider means one C library to audit and update.
- `webpki-roots` for outbound certificate verification (no system CA store in the image). Turn off `rustls-platform-verifier` in every dependency that enables it by default.
- Static musl: build in a container (alpine-based Rust image or a musl cross toolchain) because the workstation has no musl toolchain. R0 proves this with a hello-world that links rustls, aws-lc-rs and bundled SQLite (section 27).
- `aws-lc-rs` is also used for HMAC-SHA1 in TOTP and for random bytes (section 8), so no separate RustCrypto crates are needed for those.

### 3.4 Fallback
1. ring 0.17.14 for rustls and our own code, plus mail-auth with its `rust-crypto` feature (pure Rust, adds rsa, ed25519-dalek, sha1, sha2, ml-dsa, rand). Only if aws-lc-rs fails to build static on musl in R0.
2. If the owner wants no C in the TLS path at all: rustls-rustcrypto once it leaves prerelease, with mail-auth `rust-crypto`. Not proposed for the first release.

### 3.5 Honest note on "memory-safe"
SQLite (section 4), aws-lc and ring are C or assembly. They are the accepted exceptions in 07-SECURITY ("TLS provider, SQLite binding"). All of them are among the most reviewed and fuzzed code in existence, but the claim is "no `unsafe` in our code and C only in the crypto and database engines", not "no C".

## 4. SQLite

### 4.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Pros / cons |
|---|---|---|---|---|---|---|
| rusqlite (+ libsqlite3-sys) | 0.43.0 / 0.40.0 | 2026-11-15 / 2026-11-11 | MIT | Very active (repository pushed 2026-11-30), 172 M downloads, MSRV 1.89 | M: `bundled` compiles the SQLite C amalgamation (about 1 MB of binary, estimate); 490 `unsafe` lines (FFI) | Thin, synchronous, mature. Direct deps: bitflags, fallible-iterator, fallible-streaming-iterator, libsqlite3-sys, smallvec. Features we want: `bundled`, `backup`. Pinned SQLite version ships with the crate (no system library, good for static musl). |
| sqlx | 0.9.1 | 2026-11-18 | MIT OR Apache-2.0 | Active | L (macros, async pool, many dependencies) | Async facade over the same SQLite C code (it still runs a worker thread). Compile-time query checking needs a live database at build time. Over-sized for a one-user mail store. |
| tokio-rusqlite | 0.10.0 | 2026-11-20 | MIT | Active, small (711 lines, `forbid(unsafe_code)`) | S | Runs one connection on a dedicated thread with async calls. Nice, but we can do the same with `spawn_blocking` and a `Mutex`. |
| deadpool-sqlite, r2d2, r2d2_sqlite | 0.14.0 / 0.8.10 / 0.37.2 | 2026-08 / 2022-06 / 2026-11 | MIT OR Apache-2.0 / MIT/Apache-2.0 / MIT | r2d2 is stale | S | Pools are unnecessary for one writer and a few readers. |
| turso (Rust rewrite of SQLite; formerly limbo) | 0.8.4 | 2026-11-20 | MIT | Very active, pre-1.0, 147 releases | L | The only path to a SQLite engine with no C. File-format compatible by intent, but pre-1.0 with a fast release pace. Watch only. |
| redb / fjall | 5.0.0 / 3.1.13 | 2026-11-18 / 2026-10-25 | MIT OR Apache-2.0 | Active | M | Pure-Rust key-value stores. No SQL, so the dashboard queries and the planned schema (02-ARCHITECTURE) would have to be re-expressed. Reject. |
| rusqlite_migration / refinery | 2.9.0 / 0.10.0 | 2026-11-23 / 2026-10-02 | Apache-2.0 / MIT | Active | S | Optional; our schema changes are few and `PRAGMA user_version` with an ordered list of SQL strings is about 40 lines. |

### 4.2 Recommendation
**rusqlite 0.43.0** with features `bundled` and `backup`, no pool. One `Connection` for writes behind a mutex and one more for reads, both used from `tokio::task::spawn_blocking`; migrations by `user_version` in our own code.

Settings to apply on open (proposals; each is tested in R1):
- `journal_mode=WAL`, `synchronous=FULL` (a message is acknowledged only after the commit is durable; `NORMAL` can lose the last commits on power loss, which the non-negotiables forbid), `foreign_keys=ON`, `busy_timeout=5000`.
- Memory: `cache_size` about 8 MiB (SQLite's default is 2 MiB), `mmap_size=0`, `temp_store=FILE`, `wal_autocheckpoint` default (1,000 pages), `journal_size_limit` 64 MiB. Expected resident cost of SQLite: low tens of MiB at most for a database of a few MiB.
- WAL needs the `-wal` and `-shm` files next to the database on the same volume; the backup job must use the online backup API (`backup` feature) or `VACUUM INTO`, never copy the live file.

### 4.3 Fallback
tokio-rusqlite 0.10.0 if the hand-written actor grows beyond about 100 lines. sqlx only if the owner wants compile-time-checked SQL (not recommended).

## 5. HTTP server, routing, sessions, CSRF, static files

### 5.1 HTTP server and routing
| Crate | Version | Last release | Licence | Maintenance | Cost | Pros / cons |
|---|---|---|---|---|---|---|
| axum | 0.8.9 | 2026-04-14 | MIT | Active (tokio-rs), 633 M downloads, MSRV 1.80, 0 `unsafe` in `src/` | M | Router, extractors, JSON. Direct deps: axum-core, bytes, futures-util, http, http-body, http-body-util, itoa, matchit, memchr, mime, percent-encoding, pin-project-lite, serde_core, sync_wrapper, tower, tower-layer, tower-service. Features: `http1`, `tokio`, `json`, `query` (others off). TLS is not built in: we accept with tokio-rustls and hand connections to hyper. |
| hyper + hyper-util + http-body-util | 1.13.0 / 0.1.21 / 0.1.5 | 2026-11-23 / 2026-09-24 / 2026-08-12 | MIT | Very active | S to M | Axum sits on top of these. Used alone with a hand-written `match` router, it removes axum, tower, matchit and about ten small crates for roughly 150 lines of our code. |
| tower-http | 0.7.1 | 2026-08-31 | MIT | Active | M | Compression, CORS, static files, tracing layers. We need almost none of it (a security-headers function is shorter than the dependency). |
| actix-web | 4.20.0 | 2026-11-17 | MIT OR Apache-2.0 | Active | L | Own actor runtime, large tree. Reject. |
| poem / salvo / warp | 3.1.12 / 1.2.1 / 0.4.4 | 2025-07 / 2026-11 / 2026-11 | MIT OR Apache-2.0 / Apache-2.0 / MIT | Smaller communities | M to L | No advantage over axum. Reject. |
| tiny_http / rouille | 0.12.0 / 3.6.2 | 2022-10 / 2023-04 | MIT OR Apache-2.0 | Stale, blocking | S | Reject (stale, no HTTP/1.1 keep-alive tuning, no async). |

**Recommendation:** axum 0.8.9 (features as above) with hyper and hyper-util (`server`, `http1`, `service`) for the TLS accept loop. **Fallback:** hyper only with our own router (decision after R5 if the route count stays under about 40).

### 5.2 Sessions and cookies
| Option | Version | Last release | Licence | Notes |
|---|---|---|---|---|
| Own code (about 150 lines) | - | - | - | Session id: 32 random bytes from aws-lc-rs; only the SHA-256 of the id is stored in a SQLite `sessions` table; cookie `__Host-` prefix, `Secure`, `HttpOnly`, `SameSite=Strict`, `Path=/`; idle and absolute timeouts; rotate on login and on privilege change. `Cookie` header parsing is a strict split on `;`. Zero extra crates. |
| cookie | 0.18.3 | 2026-11-23 | MIT OR Apache-2.0 | 301 M downloads, 0 `unsafe`; depends on `time`. A 0.19.0 release candidate exists. Parsing and formatting only. |
| tower-sessions (+ tower-cookies, tower-sessions-core, async-trait) | 0.15.0 | 2026-02-01 | MIT | `forbid(unsafe_code)`, 5 M downloads. Pulls tower-cookies, async-trait, time and a store abstraction. Too much for one admin session. |
| axum-login | 0.19.0 | 2026-11-21 | MIT | Built on tower-sessions; 1.7 M downloads. Reject. |
| axum-extra (cookie jar) | 0.12.6 | 2026-04-14 | MIT | 64 M downloads; pulls `cookie`. Fallback only. |

**Recommendation:** own code. **Fallback:** `cookie` 0.18.3.

### 5.3 CSRF
No crate. Defence in depth with three cheap rules, all in one middleware (about 40 lines): (1) `SameSite=Strict` session cookie, (2) every state-changing request must be `application/json` or carry a custom header (`X-Requested-With`), which browsers cannot send cross-site without a CORS preflight that we deny, (3) `Origin` (or `Sec-Fetch-Site`) must match our host when present. `axum_csrf` 0.12.0 (MIT, 2026-10-22, 319 k downloads) is a double-submit-token library; not needed if the UI is a JSON single-page app. **Fallback:** a double-submit token we generate ourselves.

### 5.4 Static embedding of the web UI
| Option | Version | Last release | Licence | Notes |
|---|---|---|---|---|
| Own `build.rs` that writes a table of `include_bytes!` entries into `OUT_DIR` | - | - | - | Zero crates, about 40 lines, deterministic. Files are served with a content hash as ETag. Needs the frontend build output (`frontend/dist`) to exist before `cargo build`; the Makefile orders that. |
| rust-embed | 8.14.0 | 2026-11-11 | MIT | Derive macro; main crate `forbid(unsafe_code)`; pulls its macro crate and file-walking crates. Embeds in release, reads from disk in debug (handy). |
| include_dir | 0.7.4 | 2024-06-17 | MIT | Tiny, but no release for 17 months. |

**Recommendation:** own `build.rs`. **Fallback:** rust-embed 8.14.0.

## 6. JSON

| Crate | Version | Last release | Licence | Maintenance | Cost | Pros / cons |
|---|---|---|---|---|---|---|
| serde (+ derive) | 1.0.229 | 2026-07-18 | MIT OR Apache-2.0 | Active, 1.8 billion downloads | M (proc macros: syn, quote, proc-macro2, shared with tokio-macros and thiserror) | Standard. Needed by toml, mail-auth, instant-acme anyway. |
| serde_json | 1.0.154 | 2026-10-11 | MIT OR Apache-2.0 | Active | S | Standard, 13 `unsafe` lines. Needed by mail-auth and instant-acme anyway. |
| simd-json / sonic-rs | 0.19.0 / 0.5.12 | 2026-10 / 2026-11 | Apache-2.0 OR MIT / Apache-2.0 | Active | M | SIMD, much `unsafe`, speed we do not need. Reject. |
| miniserde / nanoserde | 0.1.46 / 0.2.1 | 2026-07 / 2025-03 | MIT OR Apache-2.0 | Quiet | S | Smaller, but the ecosystem crates already pull serde. Reject. |

**Recommendation:** serde 1.0.229 (`derive`, `std`) + serde_json 1.0.154. **Fallback:** none needed.

## 7. Password hashing and Maddy compatibility

### 7.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Notes |
|---|---|---|---|---|---|---|
| argon2 (RustCrypto) | 0.6.0 | 2026-08-27 | MIT OR Apache-2.0 | Active, 85 M downloads, MSRV 1.85 | S to M | Argon2d/i/id, configurable memory, time, lanes and output length. Direct deps: base64ct, blake2, cpufeatures (plus password-hash and getrandom by default feature). 13 `unsafe` lines (CPU-feature and block code). |
| rust-argon2 | 3.0.0 | 2025-07-17 | MIT/Apache-2.0 | Quiet | S | Independent implementation; fallback. |
| bcrypt | 0.19.3 | 2026-07-27 | MIT | Active, 26 M downloads, `forbid(unsafe_code)` | S | Verifies `$2a$`, `$2b$`, `$2x$` and `$2y$` (checked in its source). Direct deps: blowfish, base64, subtle (+ getrandom, zeroize by default features). |
| scrypt / pbkdf2 / password-hash | 0.12.0 / 0.13.0 / 0.6.1 | 2026-04 | MIT OR Apache-2.0 | Active | S | Not needed: Maddy uses neither. |
| pwhash | 1.0.0 | 2021-01-03 | MIT | Stale | S | Reject. |

### 7.2 Recommendation
**argon2 0.6.0** for all new hashes (Argon2id, parameters from 07-SECURITY: at most 64 MiB, one concurrent hash on the web path, two on the mail path; with a 400 MiB limit the tuned value should be about 19 to 32 MiB, measured in R1). **bcrypt 0.19.3** only to verify imported Maddy hashes, with re-hash to Argon2id on the first successful login (07-SECURITY, password storage). Options if the owner prefers fewer crates are in Q6.

### 7.3 Maddy hash format (verified against Maddy source, not against the docs file)
`docs/maddy-mail-server-docs.txt` shows only `auth.pass_table local_authdb { table file:/data/credentials }` and `maddy creds create`; it does not state the hash format. The dashboard plan (`docs/mail_admin_dashboard_plan.md`) and the coordinator say the live store is `credentials.db` (an SQL table under `/opt/maddy/data`), so the live backend is a SQL table, not the `file:` table of the docs file; that difference was not resolved here. The value format is the same for either backend.

From Maddy `internal/auth/pass_table/table.go` and `hash.go` (master branch; the dashboard plan pins v0.9.5, not re-read):
- Each stored value is `<algorithm>:<hash>`, split on the first colon. `maddy creds create` and password changes write `bcrypt:` followed by the raw output of Go's `bcrypt.GenerateFromPassword` (`$2a$<cost>$...`, cost is Go's `DefaultCost` which is 10 according to the Go package, not re-verified here).
- `argon2:` values are `time:memory:threads:base64(salt):base64(hash)`, Argon2id (`argon2.IDKey`), 16-byte salt, 64-byte output, standard base64 with padding. Only produced if an operator chose it.
- `sha256:` is defined but not registered by default.
- bcrypt input is limited to 72 bytes (the existing dashboard plan already enforces that).

Consequences: the importer must handle `bcrypt:` (the `bcrypt` crate verifies it) and should handle `argon2:` (parse the five fields, call `argon2` with `Params::new(memory, time, threads, Some(64))`, compare in constant time with `subtle`). Before R1 the live table must be read once, counting prefixes without printing any hash, to confirm that only `bcrypt:` occurs.

### 7.4 Side finding: plaintext secrets in a tracked doc
`docs/maddy-mail-server-docs.txt` (tracked by git) contains plaintext `maddy creds create` commands with a password for eight mailboxes (lines 208 to 215). The password is not repeated here. It should be treated as leaked into git history and rotated; see Q9.

## 8. TOTP (dashboard login)

| Option | Version | Last release | Licence | Notes |
|---|---|---|---|---|
| Own module (about 40 lines): RFC 6238 over HMAC-SHA1 from aws-lc-rs (`hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY`, present in aws-lc-rs 1.19.0), base32 decoding of the secret, constant-time compare, skew of one step, replay guard stored in SQLite | - | - | Zero new crates; HMAC is not hand-rolled, only the HOTP truncation. Base32 via data-encoding (section 23) or 15 lines. |
| totp-rs | 6.0.0 | 2026-08-06 | MIT | 13.8 M downloads, MSRV 1.88. Default features `std`, `migration`. Direct deps: constant_time_eq, hmac, sha1, sha2 (RustCrypto, a second crypto stack beside aws-lc-rs). `otpauth` and `qr` features add url and QR crates; avoid. |
| totp-lite / otpauth / base32 | 2.0.1 / 0.5.1 / 0.5.1 | 2023-10 / 2024-08 / 2024-07 | MIT / MIT / MIT OR Apache-2.0 | Quiet; no advantage. |

**Recommendation:** own module. **Fallback:** totp-rs 6.0.0 with default features off. The existing dashboard's TOTP parameters (digits, period, algorithm) must be read from the Python code in R5 so that existing secrets keep working; not checked here.

## 9. DNS resolver (TXT, MX, A/AAAA, PTR for SPF, DKIM, DMARC, ACME checks)

### 9.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Pros / cons |
|---|---|---|---|---|---|---|
| hickory-resolver (+ hickory-proto, hickory-net) | 0.26.4 | 2026-11-24 | MIT OR Apache-2.0 | Very active, 109 M downloads, MSRV 1.88; 5 `unsafe` lines in the resolver | M to L (default direct deps include moka for caching, parking_lot, rand, ipnet, hickory-net, hickory-proto) | The standard pure-Rust resolver. Required by mail-auth (`dns-hickory`), so it is in the tree whatever we choose. |
| trust-dns-resolver | 0.23.2 | 2023-10-23 | MIT OR Apache-2.0 | Old name of hickory | - | Reject. |
| domain (NLnet Labs) | 0.13.1 | 2026-11-27 | BSD-3-Clause | Active, 1,035 KB source | L | Alternative resolver, not supported by mail-auth. Reject. |
| Own DNS client | - | - | - | - | - | A DNS message parser is attack surface; reject. |

### 9.2 Recommendation
**hickory-resolver 0.26.4, used through mail-auth** (mail-auth's `Resolver` exposes `txt_lookup`, `mx_lookup`, `ipv4_lookup`, `ipv6_lookup`, `ptr_lookup` and `exists`, read in its source), so we add no resolver code of our own. Plain UDP/TCP to the system resolver (`/etc/resolv.conf` inside the container), no DNSSEC validation, our own query timeouts (03-PROTOCOLS: 5 s per lookup, 20 s per SPF evaluation).

Caveat: mail-auth's `aws-lc-rs` feature also switches on `hickory-resolver/tls-aws-lc-rs` and `dnssec-aws-lc-rs`, so DNS-over-TLS and DNSSEC code is compiled although unused. The exact minimal feature set is an R0 spike item.

**Fallback:** none; if mail-auth were dropped, `hickory-resolver` with `default-features = false, features = ["tokio", "system-config"]`.

## 10. MIME parsing and building

### 10.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Pros / cons |
|---|---|---|---|---|---|---|
| mail-parser | 1.0.3 | 2026-11-29 | Apache-2.0 OR MIT | Active (Stalwart Labs), 6.7 M downloads, MSRV 1.98 | M (537 KB source with charset tables) | Full RFC 5322 and MIME parser: headers, addresses, dates, charsets, nested parts, offsets. **Contains `unsafe`**: 108 lines, mostly SIMD scanning (`src/scan/x86.rs`, `neon.rs`, `simd.rs`) and unchecked string conversion (`store/str.rs`). Direct deps: encodify, hashify, memchr, simdutf8. **Required by mail-auth**, so it is in the tree anyway. |
| mailparse | 0.19.0 | 2026-11-21 | 0BSD | Active, 17 M downloads, `forbid(unsafe_code)`, 0 deps beyond data crates | S (47 KB) | Simpler API (`ParsedMail`, `addrparse`, `dateparse`). Slower, fewer conveniences, no `Message` summary for ENVELOPE/BODYSTRUCTURE. |
| mail-builder | 2.0.1 | 2026-11-02 | Apache-2.0 OR MIT | Active, 2.6 M downloads, `forbid(unsafe_code)`; deps encodify, web-time | S | Builds RFC-correct messages (RFC 2047 headers, quoted-printable, base64, multipart). We need it for bounce DSNs, `Date` and `Message-ID`. |
| lettre (message module) | 0.11.24 | 2026-11-17 | MIT | Active, 26 M downloads, `forbid(unsafe_code)` | M | Builder plus SMTP client in one crate; deps email_address, idna, nom, more behind features. Reject: we want neither its client nor its tree. |
| email_address | 0.2.10 | 2026-11-16 | MIT OR Apache-2.0 | Active, 113 M downloads | S | Syntax check for addresses. Our envelope validator is a few dozen lines (RFC 5321 restricted subset), and the dashboard validators already exist; own code. |
| mime | 0.3.18 | 2026-11-05 | MIT OR Apache-2.0 | Active | S | Pulled by axum already. |

### 10.2 Recommendation
**mail-parser 1.0.3** (needed by mail-auth in any case) and **mail-builder 2.0.1**. Record the `unsafe` exposure of mail-parser explicitly: it runs on untrusted input, so fuzzing (section 19) of every function we call is mandatory, and the parser runs inside the single container with a memory cap. Pin exact versions.

**Fallback:** mailparse 0.19.0 for our own parsing (IMAP FETCH, SEARCH), leaving mail-parser only inside mail-auth. That removes `unsafe` from our direct parse path but not from the tree. Q5 asks the owner.

## 11. SMTP server and client

### 11.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Verdict |
|---|---|---|---|---|---|---|
| smtp-proto | 0.2.5 | 2026-10-01 | Apache-2.0 OR MIT | Stalwart Labs; 759 k downloads; 0 `unsafe` lines, single dependency memchr; README says "fast SMTP/LMTP parser, all registered extensions"; fuzz target included | S | **Take.** Request parser (server side), response parser and EHLO parsing (client side), DATA/BDAT/AUTH receivers. No I/O, no state machine; undocumented ("start a discussion"), so we read the source and tests. |
| mail-send | 0.7.0 | 2026-11-01 | Apache-2.0 OR MIT | Stalwart Labs, 698 k downloads, 0 `unsafe` lines | M (default features pull digest-md5, cram-md5, mail-builder, dkim (mail-auth) and aws_lc_rs; mandatory deps gethostname, rustls-platform-verifier) | Optional: SMTP client with STARTTLS and AUTH. Platform verifier needs a system CA store. |
| lettre | 0.11.24 | 2026-11-17 | MIT | Active, 26 M downloads, `forbid(unsafe_code)` | M | Mature SMTP client (and builder). Client only; larger tree. Fallback client. |
| mailin / mailin-embedded | 0.6.5 / 0.8.3 | 2024-08-31 | MIT OR Apache-2.0 | Quiet, 169 k / 57 k downloads, own forge | S | Embeddable SMTP server with a handler trait, blocking I/O, no recent release. Reject: its model (callbacks, own threads) fights tokio and our fsync-before-250 rule. |
| samotop | 0.13.2 | 2022-01-30 | MIT OR Apache-2.0 | Stale (4 years), 43 k downloads | M | Async SMTP server toolkit; abandoned. Reject. |
| rsmtp | 0.1.3 | 2023-11-11 | Apache-2.0 | Abandoned, 9 k downloads | S | Reject. |

### 11.2 Recommendation
- **Server (25, 587):** write the session state machine ourselves (limits, STARTTLS, AUTH, spool-to-disk, fsync before `250`), parsing with **smtp-proto 0.2.5**.
- **Client (Brevo relay):** write a small client (about 250 lines: EHLO, STARTTLS, AUTH PLAIN, MAIL, RCPT, DATA, QUIT, response parsing by smtp-proto) over tokio-rustls with webpki-roots. This avoids mail-send's extra crates and system-CA dependency and keeps one TLS configuration. Only one relay host is used, so a general client is unnecessary.
- **Fallback:** mail-send 0.7.0 with `default-features = false, features = ["aws_lc_rs", "tls12"]`, or lettre.

## 12. IMAP protocol parsing and server layer

### 12.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Verdict |
|---|---|---|---|---|---|---|
| imap-codec | 2.0.0-alpha.10 (latest stable is 1.0.0 from 2023-08-22; the 2.0 line has had an alpha about every 2 to 4 months, latest 2026-11-02) | 2026-11-02 | MIT OR Apache-2.0 | Active (duesee; commit 2026-11-20), 473 k downloads, `forbid(unsafe_code)`, 0 `unsafe` lines; deps abnf-core, base64, chrono (alloc only), imap-types, log, nom | M | **Take, pinned exactly.** Complete IMAP4rev1 syntax plus extensions behind features, quirk handling for real clients, `arbitrary` and fuzz support. Server decoding of commands and encoding of responses. Pre-release API: each alpha may break callers. |
| imap-types | 2.0.0-alpha.8 | 2026-11-02 | MIT OR Apache-2.0 | same repository | S | Types behind imap-codec (`forbid(unsafe_code)`). Comes with it. |
| imap-next | 0.3.4 | 2026-02-18 | MIT OR Apache-2.0 | Active, 108 k downloads, `forbid(unsafe_code)`; deps imap-codec, thiserror, tracing | S (2,647 lines) | "Thin sans-I/O layer" with a `server` module that handles the awkward flows: literals, AUTHENTICATE and IDLE. Depends on an imap-codec alpha. |
| imap-proto (djc) | 0.17.0 | 2026-09-28 | MIT OR Apache-2.0 | Active, 5.2 M downloads, dep nom | S | Parses server responses and builds client commands; aimed at client libraries (README: "IMAP4rev1 ... parser ... builder"). Not a server-side command parser. Reject for the server. Not the same crate as the `imap-proto` inside the Stalwart repository (section 24). |
| async-imap / imap | 0.12.0 / 2.4.1 | 2026-09-30 / 2021-01-13 | MIT OR Apache-2.0 | Clients only | - | Not applicable to a server (useful only inside test tools). |
| melib | 0.9.0 | 2026-11-01 | EUPL-1.2 OR GPL-3.0-or-later | Active | L | Copyleft, client oriented. Reject. |

### 12.2 Recommendation
Take **imap-codec 2.0.0-alpha.10** (exact pin, vendored with `cargo vendor` so a yanked alpha cannot break the build) and **imap-next 0.3.4** for literal, AUTHENTICATE and IDLE framing. **Write the server layer ourselves**: session state machine (not-authenticated, authenticated, selected), mailbox and UID model, FETCH/STORE/SEARCH/APPEND/COPY/MOVE/EXPUNGE semantics, ENVELOPE and BODYSTRUCTURE building (from mail-parser), IDLE broadcast, limits. No library offers a usable IMAP server layer: the only maintained full server implementation is Stalwart's own (AGPL, in its repository, not a crate; section 24). The semantic layer is the biggest piece of code in the project (risk list in `docs/archive/RUST-MAIL.md`); the parser is the smaller one.

**Fallback:** imap-codec 1.0.0 (stable, 2023, missing newer fixes) plus our own framing instead of imap-next; or imap-codec 2.0 alone with our own literal handling (about 300 lines). Risk to accept: an alpha dependency in an internet-facing parser. Mitigation: exact pin, fuzzing, our own differential test corpus (imaptest, section 20).

## 13. DKIM, SPF, DMARC, ARC

### 13.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Verdict |
|---|---|---|---|---|---|---|
| mail-auth | 0.16.1 | 2026-11-28 | Apache-2.0 OR MIT | Stalwart Labs, last commit 2026-11-29 ("DKIM, ARC, DMARC: reject unsigned From ..."), 0 open issues, 801 k downloads, 47 releases, 12 `unsafe` lines; pre-1.0 | L (396 KB source, hickory, aws-lc) | **Take.** DKIM (RSA-SHA256, Ed25519, verify and sign), SPF, DMARC (including DNS tree walk, so no public-suffix list crate is needed; to be confirmed in R2), ARC (opt-in feature `arc`, verification and sealing), Authentication-Results and Received-SPF header builders, DKIM2 (post-quantum, not needed). Direct deps: encodify, getrandom, hashify, idna, mail-parser, memchr, rustls-pki-types, serde, serde_json, simdutf8, similar, hickory-resolver. |
| viaspf | 0.6.0 | 2024-05-06 | GPL-3.0-or-later | Quiet | S | Licence would make our binary GPL. Reject. |
| cfdkim | 0.3.0 | 2023-09-21 | MIT | Stale, 25 k downloads | S | Reject. |
| dkim | 0.1.1 | 2020-07-02 | MIT | Abandoned | S | Reject. |
| Own SPF, DKIM, DMARC | - | - | - | - | - | SPF macros, DKIM canonicalisation and DMARC alignment are well-known sources of mail-routing and security bugs. Reject. |

### 13.2 Recommendation
**mail-auth 0.16.1**, `default-features = false`, features `aws-lc-rs` (implies `dns-hickory`), root store `webpki-roots` instead of the default `rustls-platform-verifier`, add `arc` only when the Cloudflare-forwarding trust rule is built (R5). Our own wrapper enforces the limits of 03-PROTOCOLS section 4.1. No `generate` feature (it adds rsa and rand); no outbound signing in the first release (Brevo signs).

**Fallback:** the same crate with the `rust-crypto` feature (pure Rust: rsa, ed25519-dalek, sha1, sha2, ml-dsa, rand) if aws-lc-rs cannot be built static. The `rsa` crate's advisory status must be checked by `cargo deny` at that time (not checked here).

Concentration risk: mail-parser, mail-auth, mail-builder, smtp-proto, mail-send, encodify and hashify all come from one small organisation (Stalwart Labs). Mitigation in section 25.

## 14. ACME client and DNS-01 with Cloudflare

### 14.1 ACME candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Verdict |
|---|---|---|---|---|---|---|
| instant-acme | 0.8.5 | 2026-02-24 | Apache-2.0 | Active (djc, repository updated 2026-11-30), 4.3 M downloads, MSRV 1.70, 0 `unsafe` lines | M | **Take.** Async RFC 8555 client; `KeyAuthorization::dns_value()` returns the DNS-01 TXT value (read in its source); ARI renewal info and profiles. Direct deps: async-trait, base64, bytes, http, http-body, http-body-util, httpdate, rustls-pki-types, serde, serde_json, thiserror, tokio. Default features `aws-lc-rs` and `hyper-rustls` (HTTP client with system roots, `native-tokio`). A custom `HttpClient` trait lets us reuse our own HTTPS client and roots. Optional `rcgen` feature for CSR and key generation. |
| rustls-acme | 0.15.4 | 2026-08-11 | Apache-2.0 OR MIT | Active, 1 M downloads | M | Built around serving the challenge from the TLS listener (TLS-ALPN-01). `Dns01` exists only as a challenge type enum; no DNS-01 automation was found. Does not fit (we need DNS-01 on a mail host with port 443 used by the dashboard). |
| acme-micro | 0.14.0 | 2026-04-28 | MIT | Small (31 k downloads), fork of acme-lib | S | Blocking; thin community. Fallback only. |
| acme-lib / acme2 / lers / acme-client | 0.9.1 / 0.5.1 / 0.4.0 / 0.5.3 | 2024-01 / 2022-05 / 2023-04 / 2018-08 | MIT | Stale | S to L | Reject. |
| Own ACME client | - | - | - | - | - | JWS signing, nonce handling, order polling and error classification are about 400 lines of security-relevant code. Reject. |

### 14.2 Cloudflare DNS-01
No maintained Cloudflare API client crate was found (a crates.io search for "cloudflare" returned only unrelated or tiny crates, the largest relevant ones having under 8,000 downloads). **Write a thin client ourselves** (about 100 lines over the HTTPS client of section 15): look up the zone id (`GET /zones?name=`), create the `_acme-challenge` TXT record (`POST /zones/{id}/dns_records`), wait until the authoritative servers answer (through our resolver), tell the ACME server to validate, delete the record. Token scope: `Zone:DNS:Edit` limited to the one zone; the token is a secret read from a 0600 file or an environment variable, never logged. The existing Python helper (`helper/cloudflare_forwarding.py`) is the behavioural reference for error handling.

### 14.3 Recommendation
**instant-acme 0.8.5** with `default-features = false`, features `aws-lc-rs` and `rcgen` (CSR generation), plus our own implementation of its `HttpClient` trait (one `request` method, read in its source) over the shared HTTPS client with compiled-in roots. This avoids `hyper-rustls` reading a system CA store that the `scratch` image does not have. **rcgen 0.14.10** (MIT OR Apache-2.0, 2026-08-28, `forbid(unsafe_code)`; direct deps rustls-pki-types, time, yasna) with `default-features = false`, features `aws_lc_rs` and `pem` (its default is `ring`). **Fallback:** instant-acme's default `hyper-rustls` client and a CA bundle copied into the image (distroless/static provides one).

## 15. HTTP client (Cloudflare API, Brevo API, ACME transport)

Traffic is a few requests per day, so connection pooling, HTTP/2 and redirects are not needed.

### 15.1 Candidates
| Crate | Version | Last release | Licence | Maintenance | Cost | Pros / cons |
|---|---|---|---|---|---|---|
| hyper-util (legacy client) + hyper-rustls + http-body-util | 0.1.21 / 0.27.10 / 0.1.5 | 2026-09 / 2026-09-20 / 2026-08 | MIT / Apache-2.0 OR ISC OR MIT / MIT | Very active | S (all already in the tree through axum and instant-acme) | A wrapper of about 80 lines: JSON GET, POST and DELETE, total timeout, response size cap, no redirects, our root store. |
| reqwest | 0.13.5 | 2026-09-08 | MIT OR Apache-2.0 | Very active, 975 M downloads, MSRV 1.85 | L (adds url, tower, tower-http, system proxy, optional gzip and more; default TLS is rustls with aws-lc-rs and rustls-platform-verifier) | Convenient; the dependency cost is the objection. Fallback with `default-features = false`, `rustls-no-provider`, `json`. |
| ureq | 3.5.2 | 2026-11-12 | MIT OR Apache-2.0 | Active, 288 M downloads, `forbid(unsafe_code)`; direct deps base64, log, percent-encoding, ureq-proto, utf8-zero | S to M | Blocking, so it runs inside `spawn_blocking`. Tiny tree, but a second path to configure TLS roots and provider; check its TLS feature set before use. |
| minreq | 3.0.0 | 2026-06-15 | ISC | Active, 7.9 M downloads | S | Minimal; small community. |
| attohttpc / isahc / curl / hyper-tls | - | - | MPL-2.0 / MIT / MIT / MIT-Apache | - | - | MPL-2.0 licence to review, or C libraries (libcurl, native-tls). Reject. |

### 15.2 Recommendation
Own thin client over hyper-util + hyper-rustls (features `webpki-tokio`, `http1`, `aws-lc-rs`; no HTTP/2; `webpki-tokio` is the crate's feature name for compiled-in Mozilla roots). **Fallback:** ureq 3.5.2 in `spawn_blocking`, then reqwest.

## 16. Logging and tracing

| Crate | Version | Last release | Licence | Maintenance | Cost | Notes |
|---|---|---|---|---|---|---|
| tracing | 0.1.44 | 2025-12-18 | MIT | Active, 1.1 billion downloads, MSRV 1.65 | S | **Already mandatory** inside hickory-resolver and imap-next, so it is in the tree regardless. Structured events, spans for per-connection context. |
| tracing-subscriber | 0.3.23 | 2026-03-13 | MIT | Active, 794 M downloads | M | Features: `fmt`, `std`, `json` (uses serde_json already present). Do not enable `env-filter` (pulls the regex stack); use a level filter from config. 25 `unsafe` lines. |
| tracing-appender / tracing-journald | 0.2.5 / 0.3.2 | 2026-04 / 2025-11 | MIT | Active | S | Not needed: container logs go to stderr and the dashboard reads them. |
| log + env_logger | 0.4.35 / 0.11.12 | 2026-10 / 2026-11 | MIT OR Apache-2.0 | Active | S | Used by imap-codec (`log`); tracing's `log` compatibility can forward them. |
| slog | 2.8.2 | 2025-10-11 | MPL-2.0 OR MIT OR Apache-2.0 | Quiet | S | Reject. |

**Recommendation:** tracing 0.1.44 + tracing-subscriber 0.3.23 (`fmt`, `json`, no `env-filter`), JSON lines on stderr. Rule enforced by a test: no message bodies, passwords, tokens or full recipient lists at default level (07-SECURITY). **Fallback:** `log` and a 60-line own sink.

## 17. Configuration and CLI

### 17.1 Configuration
| Crate | Version | Last release | Licence | Maintenance | Notes |
|---|---|---|---|---|---|
| toml | 1.2.3 | 2026-11-25 | MIT OR Apache-2.0 | Active, 1.2 billion downloads, `forbid(unsafe_code)`, MSRV 1.85; deps serde_spanned, toml_datetime (parser and writer crates behind them) | Standard. Use with serde and `deny_unknown_fields`. |
| toml_edit | 0.25.21 | 2026-11-25 | MIT OR Apache-2.0 | Active | Only for round-trip editing; not needed because domains and accounts live in SQLite, not in the file. |
| figment / config | 0.10.19 / 0.15.27 | 2024-05 / 2026-09 | MIT OR Apache-2.0 | Quiet / active | Layered sources; unnecessary. |

**Recommendation:** toml 1.2.3 + serde. Static settings only (listen addresses, paths, limits, hostnames); secrets are read from files with mode 0600 or environment variables, never from the TOML file. **Fallback:** a flat `key = value` parser of our own (not preferred).

### 17.2 CLI
| Crate | Version | Last release | Licence | Notes |
|---|---|---|---|---|
| std only (`std::env::args`) | - | - | - | Enough for `serve`, `check-config`, `import-maddy`, `snapshot`, `hash-password`. |
| lexopt | 0.3.2 | 2026-02-28 | MIT | 16 M downloads, `forbid(unsafe_code)`, no dependencies. Fallback. |
| clap | 4.6.10 | 2026-11-24 | MIT OR Apache-2.0 | 1.4 billion downloads, MSRV 1.85, many sub-crates; heavy for six commands. |
| pico-args / argh / bpaf | 0.5.0 / 0.1.19 / 0.9.29 | 2022-06 / 2026-03 / 2026-11 | MIT / BSD-3-Clause / MIT OR Apache-2.0 | No advantage. |

**Recommendation:** std only. **Fallback:** lexopt 0.3.2.

## 18. Time

Server clocks are UTC. The only local-time job (daily 03:00 Asia/Dhaka backup) stays in the host timer, so no time-zone database is needed in the binary.

| Crate | Version | Last release | Licence | Notes |
|---|---|---|---|---|
| time | 0.3.55 | 2026-08-01 | MIT OR Apache-2.0 | MSRV 1.88, 1.1 billion downloads; direct deps deranged, num-conv, powerfmt, time-core. **Required by rcgen** (so in the tree). Features `std`, `formatting` (RFC 3339 and RFC 2822 formatting). |
| chrono | 0.4.45 | 2026-06-04 | MIT OR Apache-2.0 | Required by imap-codec with `alloc` only (no clock, no time-zone code). Stays inside that crate. |
| jiff | 1.0.3 | 2026-11-24 | Unlicense OR MIT | 689 KB source, time-zone aware; not needed. |
| httpdate | 1.0.3 | 2023-08-13 | MIT OR Apache-2.0 | Required by instant-acme; stable and tiny. |
| std `SystemTime`/`Instant` | - | - | - | Monotonic timers and queue schedules. |

**Recommendation:** `time` 0.3.55 for our date formatting and parsing (it is forced into the tree by rcgen), `std::time::Instant` for timers. **Fallback:** std only plus a 30-line UTC civil-date conversion.

## 19. Fuzzing and property testing

| Crate / tool | Version | Last release | Licence | Notes |
|---|---|---|---|---|
| proptest | 1.12.0 | 2026-10-10 | MIT OR Apache-2.0 | 267 M downloads, MSRV 1.88, dev-only. Runs on stable inside `cargo test`; matches 06-TEST-STRATEGY 2.2. |
| arbitrary | 1.5.0 | 2026-10-06 | MIT OR Apache-2.0 | Structure-aware inputs; imap-codec and imap-types offer an `arbitrary` feature. Needed only with fuzzing. |
| cargo-fuzz + libfuzzer-sys | 0.13.2 / 0.4.13 | 2026-06-09 / 2026-06-04 | MIT OR Apache-2.0 / (MIT OR Apache-2.0) AND NCSA | cargo-fuzz README: "needs a nightly compiler" (read in its source archive). The workstation has no rustup or nightly, so fuzzing runs in a container with a nightly toolchain. Targets live in a separate `fuzz/` workspace that is never part of a release build. libFuzzer is C++. |
| afl / honggfuzz | 0.19.0 / 0.5.63 | 2026-11-27 / 2026-11-22 | Apache-2.0 / MIT, Apache-2.0, Unlicense, WTFPL | Alternative engines; need C toolchains. Fallback. |
| bolero | 0.13.7 | 2026-10-03 | MIT | One harness for property tests under `cargo test` and for fuzz engines. Fallback if we want the same targets on stable. |
| quickcheck / insta / criterion | 1.1.0 / 1.49.0 / 0.8.2 | 2026 | Unlicense OR MIT / Apache-2.0 / Apache-2.0 OR MIT | Not needed (own golden files; no benchmarks without evidence). |

**Recommendation:** proptest (dev-dependency) from R0; cargo-fuzz with libfuzzer-sys and arbitrary from R2, in a container with a nightly toolchain (new tool, to be approved at R2, not R0). Fuzz targets: SMTP command parser, IMAP command parser, MIME parser entry points we call, DKIM/SPF record parsing, config parser, our own IMAP SEARCH and sequence-set code.

## 20. Conformance and interoperability tools (not crates)

| Tool | Purpose | Status |
|---|---|---|
| imaptest (Dovecot) | IMAP server stress and scripted compliance tests; MIT licensed per its project history (Codeberg, "changed from LGPLv2 to MIT"); official Docker image `dovecot/imaptest` | Verified from its documentation pages. Primary R3 gate. |
| Python standard library `smtplib`, `imaplib`, `ssl` | Black-box scripted scenarios against both Maddy and the new server (same scenarios, differential results) | Already available in the repo's Python environment; no new dependency. Not a crate. |
| Real clients (Thunderbird, Apple Mail, Gmail app, K-9) | Client matrix in 03-PROTOCOLS section 6 | Manual. |
| `openssl s_client -starttls smtp` and `-connect :993` | TLS and STARTTLS checks | Part of the OpenSSL command-line tool already on the workstation (not checked). |
| Let's Encrypt staging directory | ACME tests (03-PROTOCOLS section 7) | Public service. |
| swaks, testssl.sh, Pebble (ACME test server) | SMTP scripting, TLS configuration scan, local ACME server | Well-known tools; not verified in this session; each is a new tool needing approval if used. |

## 21. Backups

| Option | Version | Last release | Licence | Notes |
|---|---|---|---|---|
| Restic as an external tool (as today: daily 03:00 Asia/Dhaka to R2) | existing | - | BSD-2-Clause (not re-verified) | Keeps the working, proven path; backups stay in `host/` outside the mail binary. The new server only has to provide a consistent snapshot (SQLite online backup or `VACUUM INTO` into a staging folder, plus fsynced message files). |
| rustic_core / rustic_backend / rustic-rs | 0.14.0 / 0.8.0 / 0.12.0 | 2026-11-17 | Apache-2.0 OR MIT | Active (repository pushed 2026-11-25, 3.5 k stars), MSRV 1.91, 135 k downloads for the core library. Same repository format as restic (rustic documentation), so both tools can read each other's repositories. Pre-1.0 and its own README (in a 0.9-era copy) calls the library early-stage with API changes expected. No memory comparison with restic was found. Large dependency tree (storage backends). |

**Recommendation:** keep Restic as an external tool run from the host timer. A Rust-native alternative is technically realistic (rustic can read the existing restic repository), but it would add a very large dependency tree and a pre-1.0 API to the same binary that handles untrusted mail, for no benefit while data is 1.6 MB. **Fallback / revisit:** rustic as a separate host-side tool after R7 if the owner wants no Go binary. Because the serving container will have no shell (07-SECURITY), the snapshot hook is a subcommand of our binary (`snapshot`), invoked by the host timer.

## 22. Maildir and message storage

| Crate | Version | Last release | Licence | Notes |
|---|---|---|---|---|
| Own module (about 120 lines, `std::fs` only) | - | - | - | Write to `tmp/`, `fsync` the file, rename into place, `fsync` the directory, name files by internal id (flags and UIDs live in SQLite, so Maildir `:2,` flag suffixes are not needed); startup scan removes orphans (03-PROTOCOLS 5.3). |
| maildir | 0.6.6 | 2026-08-02 | 0BSD | 169 k downloads; deps gethostname, mailparse; 1 `unsafe` line. Models Maildir flags and filename conventions we do not use. |
| maildirs / mailbox | 0.2.2 / 0.2.0 | 2024-08 / 2017-07 | MIT / WTFPL | Quiet or abandoned. Reject. |

**Recommendation:** own module. **Fallback:** maildir 0.6.6 for the Maddy import tool, if Maddy's messages turn out to be stored as Maildir files (not checked here; Maddy's `imapsql` stores them in SQLite or an external store, to be read in 08-MIGRATION).

## 23. Small supporting crates (mostly already forced into the tree)

| Need | Choice | Notes |
|---|---|---|
| Random bytes | aws-lc-rs `rand` | No `rand` crate of our own (rand 0.10.4 is pulled by hickory anyway). |
| Hex, base64, base32 | `base64` 0.23.1 where already in the tree (imap-codec, instant-acme); hex and base32 as small own functions | base64: MIT OR Apache-2.0, 2026-08-04, 2.1 billion downloads, 46 `unsafe` hits (indicator only). |
| Error types | thiserror 2.0.21 (MIT OR Apache-2.0, in the tree via instant-acme and imap-next) | `anyhow` not needed in a server binary; map errors to protocol replies explicitly. |
| Byte buffers, searching | bytes 1.12.2, memchr 2.8.3 | Forced by tokio, hyper and mail crates. |
| Constant-time compare, zeroing | subtle 2.6.1, zeroize 1.9.2 | Forced by rustls; reuse for password and TOTP comparisons. |
| Rate limiting | own token bucket (about 30 lines) | governor 0.10.4 (MIT, 2025-12-16) is the alternative; not needed for one-account limits. |
| Allocator | system (musl) allocator | mimalloc 0.1.52 and tikv-jemallocator 0.7.0 wrap C; add only if the R0 or load-test measurement shows a problem (never without evidence). |
| Unique file locks, notify, privilege drop | not needed | The container runs as uid 10001 with `NET_BIND_SERVICE` (07-SECURITY); certificates reload in process after ACME renewal. |
| Test temp directories | tempfile 3.27.0 (MIT OR Apache-2.0, dev-only) | Propose at R1, not R0. |

## 24. Stalwart Mail (stalw.art): honest evaluation

### 24.1 Facts read on 2026-12-01
- **Licence:** dual AGPL-3.0 and the proprietary Stalwart Enterprise License v2 (SELv2), per the repository README. The `LICENSES/` folder holds AGPL-3.0-only, Apache-2.0, LicenseRef-SEL, MIT and Unlicense texts. About 85 % of features are AGPL; the README names multi-tenancy, SCIM, sharded storage and live telemetry as Enterprise. The 1.0 notes say every release's source stays public under AGPL-3.0 and that the unit, integration, conformance and stress test suites are now in a private repository.
- **Version and pace:** 1.0.0 was released 2026-10-26 (first stable, five years of development); 1.1.0 on 2026-11-09, 1.1.1 on 2026-11-16, 1.2.0 on 2026-11-23, 1.2.1 on 2026-11-26, 1.2.2 on 2026-11-30. Version 1.0 cannot open a store from earlier versions (a migration tool exists); the schema is said to be final from 1.0 on.
- **Scope:** SMTP, IMAP, POP3, JMAP, CalDAV, CardDAV, WebDAV, ManageSieve, spam filter, full-text search, many storage backends (RocksDB by default; PostgreSQL, MySQL, FoundationDB, SQLite, S3/Azure for blobs). First start runs a setup wizard on port 8080. Accounts can come from its own directory, LDAP, SQL or OIDC. The repository is a workspace of about 38 crates (calcard, common, directory, email, http, imap, imap-proto, jmap, smtp, smtp-proto, store, spam-filter, and so on).
- **ACME:** DNS-01 is supported, including a `Cloudflare` DNS provider variant with a single secret (docs pages read).
- **Memory (its own sizing page):** defaults are derived from host memory. All limits at default add up to 2,477 MiB on a 2 GiB host (1,453 MiB without the two optional 512 MiB large-account caches); RocksDB block cache is 1/8 of memory plus 128 MiB write buffers; with SQLite each connection has a 32 MiB page cache; per IMAP connection 65 to 80 KB. The page states that hosts with less than 2 GiB were not benchmarked and gives no 1 GB guidance. Benchmarks used 16 vCPUs and 64 GB.

### 24.2 What it offers as library crates
| Crate | crates.io version | Licence (crates.io) | Last release | Use for us |
|---|---|---|---|---|
| mail-parser | 1.0.3 | Apache-2.0 OR MIT | 2026-11-29 | Take (section 10). |
| mail-auth | 0.16.1 | Apache-2.0 OR MIT | 2026-11-28 | Take (section 13). |
| mail-builder | 2.0.1 | Apache-2.0 OR MIT | 2026-11-02 | Take (section 10). |
| smtp-proto | 0.2.5 | Apache-2.0 OR MIT | 2026-10-01 | Take (section 11). |
| mail-send | 0.7.0 | Apache-2.0 OR MIT | 2026-11-01 | Fallback only (section 11). |
| encodify / hashify | 1.0.3 / 0.3.2 | Apache-2.0 OR MIT | 2026-11-23 / 2026-11-01 | Transitive, forced by the crates above. |
| imap-proto (workspace crate, `crates/imap-proto`) | not on crates.io under this name | not verified (the repository is AGPL/SEL; per-crate licence not read) | - | **Cannot take.** The crates.io crate named `imap-proto` is a different project (djc, client oriented, section 12). |
| smtp, imap, jmap, store, directory and other server crates | not published | presumably AGPL-3.0 (not verified per crate) | - | **Do not take.** Linking AGPL code would put our binary under AGPL. |

Clean-room rule if we ever read Stalwart's IMAP or SMTP server code as a behavioural reference: read for behaviour only, never copy or port code; write from the RFCs and our own tests.

### 24.3 Would running Stalwart itself meet the owner's goals?
| Goal (from the plan and CLAUDE.md) | Stalwart | Assessment |
|---|---|---|
| One managed application replacing Maddy | Yes: one binary or container with web admin and CLI | Meets, and with far less custom code. |
| Native multi-domain | Multiple domains are a core feature; the Community/Enterprise boundary for multi-domain (as opposed to multi-tenancy) was not verified | Probably meets; verify before deciding. |
| API for the dashboard | A management API exists (the repository has `api/v1`, the docs mention `stalwart-cli`); its shape was not evaluated | The existing dashboard talks to Maddy through `helper/`; it would need a new adapter. |
| RAM (resident under 150 MiB at load, container limit 400 MiB) | Not measured on a 1 GB host; defaults assume at least 2 GiB; documented reductions exist (smaller caches, SQLite pool size, `maxBufferedMemory`) | Unknown. Plausible with SQLite and lowered caches, unproven. A measurement costs about 3 h. |
| Memory-safe, no `unsafe` in our code | Rust, but the default store is RocksDB (C++); SQLite option exists; its own `unsafe` usage not audited here | Comparable exposure to ours if SQLite is chosen; larger attack surface (JMAP, DAV, POP3, Sieve, full-text search, document extraction). |
| Cost $0 | Yes (AGPL, no fee) | Meets. |
| Stability | 1.0 is five weeks old, with a release every one to two weeks and a 0.x to 1.0 data migration; test suites no longer public | Young. Upgrades need a restore point each time (T3). |
| Control and learning | Upstream decides features, defaults and breaking changes | Weaker than our own code. |
| Licence obligations | AGPL: using it privately needs nothing; modifying it and offering it to network users requires offering the modified source | Fine for unmodified use. |

**Honest conclusion.** Stalwart is the lowest-effort and lowest-correctness-risk way to reach "one managed multi-domain mail server": it already passes the IMAP client matrix that is the largest risk of the custom plan (risk list in `docs/archive/RUST-MAIL.md`). Its costs are an unmeasured RAM footprint on this VM, a much larger feature surface than 1 account needs, a young release line, and a dashboard adapter rewrite. The custom Rust server is justified by the owner's decision D-137, by the small scope (one account, no JMAP, DAV, POP3 or Sieve), by a smaller attack surface that we can fuzz end to end, and by full control over upgrades. It costs weeks to months and carries the IMAP-semantics risk. Both paths take the same four Stalwart library crates, so reuse is not a differentiator.

Recommendation: do not switch, but do not start R1 without first spending a time-boxed spike (about 3 h, workstation container, not the VM) to measure Stalwart with SQLite and reduced caches (idle and under the load test of 06-TEST-STRATEGY) and to confirm multi-domain and the management API in the Community edition. If it fits in 150 MiB and covers the dashboard needs, the owner can compare "2 to 3 months of custom work" against "an adapter". This is question Q2.

## 25. Supply-chain policy

### 25.1 Rules
1. **Minimum crates.** A crate is added only if (a) it implements protocol, crypto or parsing logic that is security-critical and that we should not own, or (b) it is forced by such a crate. Everything else is written by us (examples decided above: cookie handling, CSRF, TOTP, rate limiter, Maildir, static embedding, Cloudflare client, CLI).
2. **New-crate checklist** (recorded in a D- entry): licence on the allow-list, last release within 12 months (or a written reason), downloads, count of `unsafe` lines, MSRV not above the pinned toolchain, number of transitive crates added (`cargo tree` before and after), number of maintainers or organisations (concentration), build script or proc macro present, owner approval.
3. **Lockfile.** `Cargo.lock` is committed; all builds and tests use `--locked`; never hand-edited; changed only by `cargo update -p <crate> --precise <version>` in a reviewed commit that shows the dependency diff (compare `cargo tree` output before and after).
4. **Exact pins** (`=x.y.z`) in `Cargo.toml` for pre-release or fast-moving crates (imap-codec, imap-types, imap-next, mail-auth, mail-parser). Others use caret ranges with the lockfile as the real pin.
5. **Sources.** crates.io only. No git dependencies, no path dependencies outside the workspace, no patch sections without a D- entry.
6. **Build isolation.** Dependencies are fetched once (`cargo fetch --locked`), then built offline in a pinned builder container (image pinned by digest) that holds no secrets. Build scripts (libsqlite3-sys, aws-lc-sys, `cc`) and proc macros execute at build time; the list of crates with build scripts is regenerated with `cargo metadata` and reviewed when it changes.
7. **Unsafe policy.** `#![forbid(unsafe_code)]` in all our crates (CI fails otherwise). The set of dependencies with `unsafe` is known and small in intent: tokio, aws-lc-rs and aws-lc-sys, rusqlite and libsqlite3-sys, mail-parser (SIMD), hyper, hyper-util, serde_json, argon2, memchr, bytes, time, base64, getrandom. `cargo-geiger` (0.14.0) can print this as an informational report; it is not a gate.

### 25.2 Tools
| Tool | Version | Last release | Licence | Role | Proposal |
|---|---|---|---|---|---|
| cargo-deny | 0.22.2 (0.22.0 installed on the workstation) | 2026-11-27 | MIT OR Apache-2.0 | Advisories (RustSec database), licence allow-list, bans (for example `openssl`, `native-tls`, git sources), duplicate versions, source registry check | **Adopt at R0.** Allow-list proposal: MIT, Apache-2.0, ISC, BSD-3-Clause, 0BSD, Unlicense, Zlib, CDLA-Permissive-2.0 (webpki-roots), MIT-0, and the composite expressions of aws-lc-sys (ISC, Apache-2.0, MIT, BSD-3-Clause). Deny GPL, AGPL, LGPL, MPL (review case by case). |
| cargo-audit | 0.23.0 | 2026-11-10 | Apache-2.0 OR MIT | Same advisory database as cargo-deny | Redundant with cargo-deny; 07-SECURITY lists both. Proposal: deny only (one tool less); keep audit as an optional fallback. |
| cargo-vet | 0.10.3 | 2026-10-22 | Apache-2.0/MIT | Records that a named person audited a crate version; can import other organisations' audit sets | **Adopt at R5**, before the shadow period, in baseline mode (all current crates exempted, then audits added for crates that change). Initial setup is a few hours; its value depends on which public audit sets can be imported (not checked). |
| cargo-geiger | 0.14.0 | 2026-10-12 | Apache-2.0 OR MIT | `unsafe` counts per crate | Optional report. |
| cargo-auditable | 0.7.8 | 2026-11-25 | MIT OR Apache-2.0 | Embeds the dependency list in the binary so a deployed binary can be scanned later | Optional; small. |
| cargo-machete | 0.10.1 | 2026-11-16 | MIT | Finds unused dependencies without nightly | Optional, useful for keeping the budget. |
| cargo-udeps | 0.1.61 | 2026-04-29 | MIT OR Apache-2.0 | Same, needs nightly | Skip. |
| cargo-nextest, cargo-chef, cargo-about | 0.9.152, 0.1.78, 0.9.3 | 2026 | Apache-2.0 OR MIT | Faster test runner, Docker layer caching, licence notices | Not needed. |
| cargo-zigbuild, cross | 0.24.1, 0.2.5 | 2026-11-04, 2023-02-04 | MIT, MIT OR Apache-2.0 | Cross compilation helpers | zigbuild needs zig (not installed); `cross` is stale. A plain builder container is simpler (Q1). |

### 25.3 Vendoring
`cargo vendor` of the final tree would hold a few hundred crates. Proposal: do not commit a `vendor/` folder (size and review noise); instead, at each release, produce a `cargo vendor` archive with its SHA-256, store it with the release artefacts in the backup bucket, and build from it offline. This guarantees the release can be rebuilt even if a crate is yanked or crates.io is unavailable. Required for the imap-codec alpha at the latest at R3.

### 25.4 Updates
Advisories are triaged within 2 days (07-SECURITY). A monthly window checks for new releases of each direct dependency, one crate at a time, with its tier gate (T2 for backend code, T3 for the mail path). Prerelease crates (imap-codec alpha) are checked at every window because a 2.0 stable release changes the API.

## 26. Proposed dependency budget

Counts below are estimates; R0 measures them with `cargo tree` (unique crates, normal and build dependencies, excluding dev) and the budget is adopted only after the owner has seen the measured numbers.

| Item | Proposed limit | Expected (estimate) |
|---|---|---|
| Direct runtime dependencies in the final product (R0 to R7) | at most 30 | about 28 (listed in 26.1) |
| Direct dev-only dependencies | at most 4 | proptest, tempfile, arbitrary and libfuzzer-sys (fuzz workspace only) |
| Transitive crates in the release binary, unique | at most 220 | 170 to 230 (the big contributors: hickory (about 45), mail-auth stack (about 40 including idna), axum and hyper (about 35), serde and proc macros (about 15), rustls and aws-lc (about 12), instant-acme and rcgen (about 20), rusqlite (about 8), imap-codec with nom and chrono (about 15)) |
| Dependencies containing C or assembly | at most 3 (aws-lc-sys, libsqlite3-sys, and `cc` as build tool) | 2 at runtime |
| Direct dependencies from one small organisation | at most 6 | 6 (Stalwart Labs: mail-parser, mail-auth, mail-builder, smtp-proto plus encodify and hashify transitively) |
| Release binary (static musl, stripped, `opt-level` `z` or `s` considered) | at most 20 MB | unknown; measured in R0 on the proof binary and again each stage |
| Clean release build on the workstation | at most 15 min | unknown; measured |
| Prerelease dependencies | at most 2 | 2 (imap-codec, imap-types, both alpha, counted as one family) |

### 26.1 Expected final direct set (not approved; staged in section 27)
tokio, rustls, tokio-rustls, aws-lc-rs, webpki-roots, rusqlite, axum, hyper, hyper-util, hyper-rustls, http-body-util, serde, serde_json, toml, argon2, bcrypt (optional, Q6), mail-auth, mail-parser, mail-builder, smtp-proto, imap-codec, imap-next, instant-acme, rcgen, tracing, tracing-subscriber, time, thiserror, base64.
Dev only: proptest, tempfile; fuzz workspace: cargo-fuzz (tool), libfuzzer-sys, arbitrary.

## 27. Proposed approved set

### 27.1 Stage R0 only (minimal)
R0 delivers the workspace, `make rust-check` and the protocol harness (the harness reuses the Maddy test scenarios, which are Python and use the standard library, so they need no Rust crates). The only extra R0 work that needs crates is a build-proof binary that de-risks the two C dependencies and the static musl build, and measures size, build time and idle memory. Proposed approvals:

1. **tokio 1.54.1**, features `rt`, `net`, `io-util`, `time`, `sync`, `macros` (build proof and later the server runtime).
2. **rustls 0.23.46**, `default-features = false`, features `aws_lc_rs`, `std`, `tls12`.
3. **tokio-rustls 0.26.6**, `default-features = false`, features `aws_lc_rs`, `tls12`.
4. **aws-lc-rs 1.19.0** (pulled in by 2 and 3; listed so that the C build is explicitly approved).
5. **rusqlite 0.43.0**, features `bundled`, `backup` (brings libsqlite3-sys 0.40.0 and bitflags, fallible-iterator, fallible-streaming-iterator, smallvec).
6. **proptest 1.12.0**, dev-dependency only.

Tools and images for R0:

7. **cargo-deny** (already installed as 0.22.0; configuration file `deny.toml` in the repository). No new install.
8. **A musl static builder container image** for Rust, pinned by digest (candidate: the official `rust` image variant based on Alpine; exact name and digest to be chosen and verified in R0 and recorded). Needed because the workstation has no musl toolchain (Q1).

If the owner wants an even smaller R0, items 1 to 5 can wait, leaving only proptest, cargo-deny and the empty workspace; the C and musl risk would then move to R1.

### 27.2 Later stages (information only, each needs its own approval)
| Stage | First needed crates and tools |
|---|---|
| R1 storage and import | argon2, bcrypt (if Q6 says import), time, thiserror, tempfile (dev), serde and serde_json for import files, tracing and tracing-subscriber |
| R2 SMTP inbound | smtp-proto, mail-parser, mail-auth (with hickory-resolver), toml, cargo-fuzz with libfuzzer-sys and arbitrary (nightly container) |
| R3 IMAP | imap-codec and imap-types (exact pin), imap-next, imaptest (Docker image) |
| R4 submission and queue | mail-builder (bounce DSN), our own Brevo client |
| R5 ACME, domains, API | axum, hyper, hyper-util, http-body-util, hyper-rustls, webpki-roots, instant-acme, rcgen, cargo-vet |
| R6 shadow and R7 cutover | no new crates |

## 28. Questions for the owner (to be asked with AskUserQuestion, one decision each, recommended option first)

1. **Q1 Static musl build route.** (a) Pinned builder container image, nothing installed on the workstation (recommended); (b) install `musl` and the Rust musl target packages on the workstation (system packages); (c) install zig and cargo-zigbuild.
2. **Q2 Stalwart spike.** (a) Spend about 3 h measuring Stalwart in a workstation container before R1 starts, then decide (recommended); (b) stay with D-137 and skip the spike; (c) switch to Stalwart now.
3. **Q3 Crypto provider.** (a) aws-lc-rs everywhere (recommended; one provider, required by mail-auth's default path); (b) ring for rustls plus mail-auth `rust-crypto` (pure Rust DKIM, but two stacks); (c) wait for a pure-Rust provider (rustls-rustcrypto is prerelease).
4. **Q4 IMAP parser.** Accept an alpha `imap-codec` 2.0 (exact pin, vendored, fuzzed) (recommended), or use the stable 1.0.0 from 2023 (older, fewer fixes), or write our own IMAP parser (not recommended: large attack surface and test burden).
5. **Q5 mail-parser unsafe.** Accept mail-parser's 108 `unsafe` lines (SIMD scanning; required by mail-auth in any case) with fuzzing (recommended), or additionally use `mailparse` (no `unsafe`) for our own parsing paths (two parsers in the tree).
6. **Q6 Existing password hashes.** (a) Reset the password(s) at cutover and skip the `bcrypt` crate and the importer (recommended while there is one live account; simplest, but the owner re-enters the password on each device and the password-storage line of 07-SECURITY must be amended); (b) import Maddy `bcrypt:` hashes and re-hash to Argon2id on first login (no user-visible change, adds the bcrypt crate and importer code); (c) also support Maddy `argon2:` values (only if the live table contains them).
7. **Q7 HTTP framework.** axum (recommended) or hyper with a hand-written router (about ten fewer crates, about 150 more lines of our code).
8. **Q8 Supply-chain tooling.** cargo-deny at R0 and cargo-vet at R5, dropping cargo-audit as redundant (recommended), or all three from R0, or cargo-deny only.
9. **Q9 Plaintext passwords in a tracked file.** `docs/maddy-mail-server-docs.txt` contains plaintext mailbox passwords (lines 208 to 215) and is tracked by git. Rotate the passwords and remove the lines from the file (recommended; a history rewrite is not proposed), or leave as is. This is not a dependency question but was found while reading the file; it needs an owner decision and a D- entry.
10. **Q10 Budgets.** Accept the budget table in section 26 as the starting limits (recommended; revisited after R0 measurements), or set different limits.
11. **Q11 Vendoring.** Release-time `cargo vendor` archive stored with release artefacts (recommended), commit `vendor/` to the repository, or no vendoring.

## 29. What could not be verified, and caveats
- Compile-time and binary-size impacts are estimates; nothing was built. R0 measures them.
- The `unsafe` counts are a text search of the latest published source (non-comment lines containing the word `unsafe`, excluding the lint names); they include tests and FFI declarations, and the count for rustls was re-run on 0.23.46 after first reading a development version.
- Transitive dependency totals are estimates from the direct dependency lists, not a resolved `cargo tree`.
- crates.io download counts, release dates and MSRV were read once on 2026-12-01 and change daily.
- Maddy hash format was read from the Maddy GitHub master branch; the pinned production version (v0.9.5 in the dashboard plan) was not re-read, and the live credentials table was not inspected (no live access was used). Go's bcrypt default cost of 10 is from the Go package documentation as remembered, not re-fetched.
- `docs/maddy-mail-server-docs.txt` says `table file:/data/credentials` while the dashboard plan and the coordinator say `credentials.db`; not reconciled here.
- The Stalwart Community versus Enterprise boundary for multi-domain, the shape of its management API, the licence of each workspace crate, its `unsafe` usage and its real memory use on 1 GB were not verified.
- Restic's licence, the behaviour of swaks, testssl.sh and Pebble, and rustic's memory use were not verified. imaptest's licence (MIT) was read from search results quoting its project history, not from its COPYING file.
- The `aws-lc-rs` HMAC-SHA1 constant and the instant-acme `HttpClient` trait were read in the source archives; their behaviour was not run.
- The exact minimal feature set of mail-auth (without DNS-over-TLS, DNSSEC and the platform verifier) and of instant-acme (`default-features = false` with `rcgen`) is an R0 spike item.
- Date of this plan: 2026-12-01. Sources: crates.io API and source archives (static.crates.io), docs.rs pages for rustls, mail-auth and instant-acme, the aws-lc-rs build requirements page, the Maddy repository (`internal/auth/pass_table`), maddy.email reference, stalw.art docs (requirements, install, memory sizing, ACME challenges, DNS providers), the Stalwart GitHub repository and releases, the Linuxiac Stalwart 1.0 article, GitHub API for commit dates.
