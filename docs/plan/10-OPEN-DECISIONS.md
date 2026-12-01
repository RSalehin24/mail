# 10 Open decisions

Status: Draft (not approved)
Each item is worded to go straight into AskUserQuestion: one decision, 2 to 4 options, recommended first. Group = which call asks it. Answers are recorded in `docs/archive/DECISIONS.md` the same day. Design approvals (one per document) are not listed here; they are asked per document at the end of each planning step.

## Still open (read this first; the tables below keep the history and many are answered or void)
| Item | Question | Ask before |
|---|---|---|
| Q8 | `cargo audit`: 07-SECURITY section 3.6 (approved) requires it, only `cargo deny` is approved and used. Add `cargo audit` as a tool, or amend 07 to rely on `cargo deny` (recommended: it checks the same advisory database) | next owner batch |
| Q7, Q10, Q11 | HTTP framework, dependency budgets, vendoring | R5 |
| C2 to C5 | Inbound mode per new subdomain, apex MX, Cloudflare token, `mail@`/`website@` rules | R5 (7.7) |
| D2, D3, D5, D6, D8, D9 | Quarantine versus reject, port 465, archive key custody, Argon2 parameters, first-release cuts, mail clients | before the node that needs it (D6 before 3.4) |
| H2 to H4 | What stays on the host, rehearsal tool, deploy mechanism | R6 |

## A. Incident and facts (ANSWERED 2026-12-01, D-141: A1 do not rotate; A2 yes, 1 account)
## B1 answered: `rust/` in this repo. C1 answered: wait for Rust, no interim. (D-141)
| Id | Question | Options (recommended first) | Why it matters |
|---|---|---|---|
| A1 | The Brevo SMTP login and key were printed once into a subagent's tool output during the read-only inspection of `submission-relay.conf` (my masking missed the `auth plain` line). They are not in any file. Rotate the key? | Rotate now, owner does it in Brevo, I then ask before updating the VM secret (Recommended) / Rotate at the shadow start, since it must change anyway / Do not rotate | The key is visible in this session's transcript only, but rotating is cheap and the shadow period needs a new key anyway. Updating the key on the VM is a secret change (asked separately). |
| A2 | Live data shows 1 account and 23 messages, while CLAUDE.md and the old status notes say 9 mailboxes. Is 1 account what you expect? | Yes, update CLAUDE.md and the notes to say 1 account (Recommended) / No, investigate before the plan goes on | Scope and test data depend on it. Read-only DB counts, verified 2026-12-01. |

## B. Project set-up (ask before R0)
| Id | Question | Options | Why |
|---|---|---|---|
| B1 | Where does the Rust code live? | `rust/` in this repo (Recommended: one Makefile, one CI-style check, shared tests and frontend) / A new repository (clean history, but tests and frontend are duplicated or linked) | Layout of the workspace and Makefile |
| B2 | Crate policy | Few well-known crates, each approved and logged, `cargo deny` and `cargo audit` in the checks (Recommended) / Standard library plus the minimum (rustls, SQLite) and write the rest ourselves (more code to audit, more time: +40 h 0 min estimated) / Vendor every crate in the repo (offline builds, larger repo) | Supply-chain risk versus effort; 05-DEPENDENCIES gives the candidate list |
| B3 | Approve the R0 crate set in 05-DEPENDENCIES | Approve as listed (Recommended once 05 is final) / Approve with changes (Other) | Hard rule: no dependency without approval |
| B4 | New development tools (`cargo-deny`, `cargo-audit`, `cargo-fuzz` on nightly, `imaptest`, `swaks`, `testssl.sh`) | Approve all for the workstation only (Recommended) / Approve only `cargo-deny` and `cargo-audit` now | Hard rule: no tools without approval |

## C. Subdomains
| Id | Question | Options | Why |
|---|---|---|---|
| C1 | Interim path for `library` and `cloud` while Rust is built | Interim on Maddy, about 17 h 0 min, live in about a week (Recommended) / Wait for the Rust cutover, about 3 to 5 months / Other | 09-ROADMAP section 4. The interim is a T3 change; its approval would be asked again with the exact steps |
| C2 | Inbound mode for new subdomains | Direct MX to the mail host (Recommended: no Worker, no per-address Cloudflare verification) / Cloudflare Email Routing per subdomain (same as the apex today) | 04-DOMAINS section 4 |
| C3 | The apex `rsalehin24.me` inbound | Stays on Cloudflare Email Routing for now (Recommended) / Move the apex MX to the VM at cutover | The VM has never been the MX; moving it is a separate T3 change |
| C4 | Cloudflare token for the app to create DNS records itself | Manual records from the checklist for now (Recommended) / A DNS-edit token for the zone later (also needed for ACME DNS-01) | Secrets and scope; manual keeps the app read-only on DNS |
| C5 | The legacy Email Routing rules `mail@` and `website@` that forward straight to Gmail | Keep unchanged (Recommended) / Move them into the new server as forwarding rules at cutover | Behaviour at cutover |

## D. Design choices
| Id | Question | Options | Why |
|---|---|---|---|
| D1 | Backups | ANSWERED D-142: native Rust backup (02 section 11) | |
| D2 | Inbound authentication failures | Quarantine into Junk, same as Maddy today (Recommended) / Reject when the sender's DMARC says reject | 03 section 1.2 |
| D3 | Port 465 (implicit TLS submission) | Not offered (Recommended; today it is not served) / Offer 465 as well, opens a firewall port | Client compatibility versus a firewall change |
| D4 | Boot-time DNS update | ANSWERED by D-144 (no Python or extra units on the server): becomes a task inside the app | It runs before the app can start; failure isolation |
| D5 | Deleted-mailbox archive key custody | Keep today's scheme: key file on the VM, included in encrypted backups (Recommended) / Owner-held key | Recovery after a disaster versus theft of the VM |
| D6 | Password hashing parameters (Argon2id) | OWASP minimum m=19 MiB, t=2, p=1 (Recommended; today's `HASH_MEMORY_KIB` is the starting point) / Higher, with a longer login | Memory on a 952 MB VM |
| D7 | Maddy password hashes | ANSWERED D-142: reset the password at cutover | 08 section 4.2 |
| D8 | First-release cuts (09 section 3) | Take the drop-unused-routes and archive cuts (Recommended) / Also cut MOVE and body search / Cut nothing | Effort versus features |
| D9 | Which clients do you really use (for the client matrix) | Thunderbird, Apple Mail, Gmail app, K-9, Outlook (select) | Focuses the real-client test time |

## E. (Superseded by D-145: no shadow period; the questions E1 to E5 are void)
| Id | Question | Options | Why |
|---|---|---|---|

## G. From the crate research (05-DEPENDENCIES section 28; ask before R0)
Q1 musl build route (builder container image recommended); Q3 crypto provider (aws-lc-rs recommended); Q4 imap-codec 2.0 alpha pinned and fuzzed (recommended); Q5 accept mail-parser's `unsafe` (recommended; note it conflicts with 07 section 3.1 'no unsafe in our code', which stays true for our crates); Q7 axum or hyper alone; Q8 cargo-deny now, cargo-vet at R5, cargo-audit dropped; Q10 budget table; Q11 vendoring as release archive. Answered: Q2 (Stalwart spike) skipped (D-142), Q6 (hash) reset (D-142), Q9 (plaintext passwords) rotate and remove (D-142).

## F. Facts not yet verified (to check during the work, not decisions)
- Brevo free tier: number of authenticated sending domains allowed.
- The `delivery.rsalehin24.me` MX record and whether Cloudflare Email Routing subdomain support is enabled in the account.
- Whether the parent `_dmarc` record's `sp=` tag affects the subdomains (read DNS during R0).
- The Let's Encrypt certificate rate limits for the cutover day.
- Crate details: see 05-DEPENDENCIES section 0 (everything there is verified against crates.io or marked unverified).

## H. Clean server (H1 answered by D-145: done in place, no rehearsal; H2 to H4 remain)
| Id | Question | Options | Why |
|---|---|---|---|
| H1 | How does the server get clean? | In place after the 14-day hold, with an approved package list and a rehearsal on a local VM (Recommended; $0) / Rebuild from a fresh VM image (needs a second disk or VM during the move, against the $0 free-tier limit) | 02 section 13 |
| H2 | What stays on the host | systemd, sshd, Google guest agent, time sync, AppArmor, unattended-upgrades, the application (Recommended) / The same without unattended-upgrades (patch by hand) | OS security patches versus the fewest packages |
| H3 | Local rehearsal tool | QEMU/KVM on the workstation with the Ubuntu cloud image (Recommended; workstation only) / Rehearse directly on the VM with `apt-get -s` only | New tool approval; safer removal |
| H4 | Deploy mechanism | `deploy.sh`: upload, SHA-256 check, `check-config`, symlink flip, restart; `rollback.sh` flips back (Recommended) / Manual copy | Releases without Docker |


## I. After the clean-up (DISMISSED by the owner, D-146: no stopgap, fresh dashboard enrolment, old archives dropped; kept here for the record)
| Id | Question | Options | Why |
|---|---|---|---|
| I1 | Dashboard identity (password hash, TOTP secret, recovery codes) | Import from the restore point so the same password and TOTP keep working (Recommended) / Start fresh with `mailadmin bootstrap` and a new TOTP | 08 section 4.3 |
| I2 | The 20 deleted-mailbox recovery records and archives | Import them with their keys (Recommended; 7-day retention policy continues) / Drop them | 08 section 4.4 |
| I3 | Incoming mail while the server is down | Cloudflare rule: forward the account address to your Gmail meanwhile, a reversible Cloudflare change (Recommended) / Do nothing, senders get delivery failures | 08 section 6 |
| I4 | First deployment scope | Go live as soon as mail, IMAP, submission, TLS and the dashboard work; subdomains right after (Recommended, shortest outage) / Wait for the full plan including the Domains tab | Mail is down until R6 |
| I5 | Where the restore point lives | Keep on the workstation and add an encrypted external copy (Recommended) / Workstation only | It holds the only plaintext copy of the data and secrets |
