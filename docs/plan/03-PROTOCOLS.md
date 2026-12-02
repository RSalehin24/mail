# 03 Protocols

Status: Approved (2026-12-01, D-143)
Live Maddy values are in 00-INVENTORY part C section 2 (SMTP and submission: rate 20 per second and 10 concurrent for `all`; no size limit, no per-IP limits). Where a number below differs from live, it is a proposal.

Goal of the subset: the smallest command set that real clients and real senders need, specified exactly so each command is a testable unit. Anything not listed gets `502`/`BAD`/`NO` and is logged once per connection.

## 1. SMTP inbound (port 25), RFC 5321
### 1.1 Commands and extensions
| Item | Spec | First release |
|---|---|---|
| EHLO, HELO | 5321 | yes |
| MAIL FROM, RCPT TO, DATA, RSET, NOOP, QUIT | 5321 | yes |
| VRFY, EXPN | 5321 | answer `252` / `502`, no information |
| STARTTLS | 3207 | yes (offered, not required on 25: public senders may be plaintext; policy: log it) |
| PIPELINING | 2920 | yes |
| SIZE | 1870 | yes, advertises the limit (section 8) |
| 8BITMIME | 6152 | yes |
| ENHANCEDSTATUSCODES | 2034 | yes |
| SMTPUTF8 | 6531 | cut from R2, accept ASCII addresses only; revisit if a client needs it |
| CHUNKING/BDAT | 3030 | cut |
| DSN, REQUIRETLS, BINARYMIME | 3461, 8689, 3030 | cut |

### 1.2 Acceptance rules (in this order)
1. Greeting delay and connection limits (section 8). Reject a client that sends data before the greeting is finished.
2. `MAIL FROM`: syntax; `SIZE=` over limit gets `552` at once; null sender allowed only for bounces.
3. `RCPT TO`: the domain must be in the domain table (04-DOMAINS), the local part must be a live mailbox or a forwarding rule of that domain; otherwise `550 5.1.1`. Never accept then bounce later ("no backscatter").
4. Sender checks at the `DATA` end, then one decision. **Parity with the live Maddy config** (`require_mx_record`, `dkim`, `spf`, `dmarc yes` with Maddy defaults): a failure quarantines the message into Junk instead of rejecting it; only unknown recipients are hard-rejected (`550 5.1.1`). Live evidence: in 9 days Maddy quarantined 75 messages (all by `require_mx_record`) and rejected 89 RCPTs for unknown users. The first release keeps that; rejecting on DMARC `p=reject` is an option for the owner (10-OPEN-DECISIONS).
   - SPF (7208) result recorded in `Authentication-Results`.
   - DKIM (6376) signatures verified (RSA-SHA256, Ed25519-SHA256); result recorded.
   - DMARC (7489) evaluated from SPF and DKIM alignment; the policy decides Junk versus Inbox (`p=reject` or `quarantine` failures go to Junk, `none` goes to Inbox).
   - The sender domain must have an MX or address record (require MX); a null MX (RFC 7505) counts as none; failure goes to Junk.
   - As built (R2, D-159): Junk if the sender domain cannot receive mail, DMARC fails with `p=reject` or `quarantine`, or SPF fails hard without an aligned DMARC pass. A broken DKIM signature alone, softfail and neutral are only recorded. A DNS failure that may pass (timeout, server error) judges nothing. Lookups: 5 s, 2 attempts, resolver cache including negative answers; each stage has its own limit (SPF 20 s, MX 10 s, DKIM 15 s, DMARC 15 s).
   - Also Junk (found by break-testing): a `From` that DMARC cannot be applied to (two `From` headers, two author domains, a domain with a trailing dot). The header limits of section 8 are measured to the first blank line and applied before anything parses the message.
   - Mail arriving through Cloudflare Email Routing breaks SPF and often DMARC alignment (it re-sends from Cloudflare). Messages from the Cloudflare routing hosts are judged on the original authentication results Cloudflare adds (and ARC, 8617), not on our own SPF. Mail on `direct` domains (04-DOMAINS) is judged on our own checks. **This rule is not built yet:** it needs ARC and arrives in R5 (05-DEPENDENCIES section 13); until then forwarded mail is judged like any other.
5. Message headers: add `Received`, `Authentication-Results`, `Return-Path` (final delivery) once, strip any pre-existing `Authentication-Results` claiming our hostname.
6. Size and structure limits (section 8); then delivery: write the message to a temporary file, `fsync` it, rename it into the account directory, `fsync` the directories, commit the index row, and only then send `250`. A crash before `250` means the sender retries; a crash after `250` loses nothing.
7. Multiple recipients: one transaction, per-recipient result at `RCPT`; local delivery is all-or-nothing per recipient, never partial for a single recipient.

### 1.3 Local delivery targets
Mailbox (one file plus index row, 02 section 4), forward (re-queue to an external address through the relay, with a loop limit of 3 hops via a `X-Forwarded-By` counter; a message that already has 3 is not forwarded again; it is refused `554 5.4.6` only when no local copy is left, D-178), or reject. A forwarded copy is sent with envelope sender and `From` of the forwarding address (`"<author> via <domain>"`), the author in `Reply-To` (D-175); `Sender`, `Return-Path` and `DKIM-Signature` are removed. Mail judged junk and bounces (null sender) are not forwarded; it goes to the mailbox's Junk if the address has one (D-177). A rule with `keep_local` also delivers to the mailbox. There is no per-mailbox quota (D-155); a full disk gives a temporary `452 4.3.1`.

## 2. Submission (port 587), RFC 6409
- TLS: `STARTTLS` mandatory before `AUTH`; TLS 1.2 or later; certificate from the ACME store. Port 465 (implicit TLS submission, RFC 8314) is an optional addition for clients that prefer it (decision in 10-OPEN-DECISIONS; the firewall opens only 25, 587, 993, 443 today).
- AUTH: `PLAIN` (RFC 4616) and `LOGIN` (de facto, Outlook), only after TLS. No `CRAM-MD5`, no `XOAUTH2`.
- `MAIL FROM` address must equal the authenticated login address (or an address the account is allowed to send as; one account, one address in the first release). Header `From` is checked the same way; mismatch gives `553 5.7.1`.
- Recipients: any external or local address, subject to per-account rate limits (section 8).
- After `250` the message is in the outbound queue (section 3); the client never waits for the relay.
- Adds `Date` and `Message-ID` if missing; never adds a `Received` line that reveals the client IP beyond what is required.

## 3. Outbound queue, relay and bounces
- Storage: one file per message (same fsync rules as delivery) plus a SQLite row per recipient: `id, recipient, attempts, next_attempt, last_error, state`.
- Relay: Brevo SMTP (`smtp-relay.brevo.com`, port 587, STARTTLS, authenticated with the Brevo SMTP key). TLS verification on (no downgrade), SNI, 1 connection reused for a batch, one concurrent delivery per relay connection (free tier limits). The DKIM signature for outbound mail is made by Brevo; our server signs nothing in the first release (see section 4.4).
- Retry schedule: attempts at +1 min, +5 min, +15 min, +1 h, +3 h, +6 h, then every 12 h until 4 days. After 4 days or a permanent `5xx` from the relay, the message is bounced.
- Bounces: a DSN (RFC 3464) with the original headers and the first 10 KiB of the body, sent to the envelope sender if the sender is a local account; messages whose envelope sender is not local are dropped with a log line, never bounced outward (no backscatter).
- A warning DSN is sent once after 4 h of delay (optional, may be cut).
- Observability: queue length, oldest age and last relay result are exposed in the control API and monitors.

## 4. Authentication standards
### 4.1 SPF (RFC 7208)
Evaluation limits: 10 DNS lookups, 2 void lookups, 5 s per lookup, 20 s per evaluation. Records and macros parsed by the chosen crate (05-DEPENDENCIES), **Gap:** `mail-auth` enforces the 10-lookup and 20 s limits but not the 2 void-lookup limit, and no wrapper adds it.
### 4.2 DKIM (RFC 6376, 8463)
Verify only; accept `rsa-sha256` (min key 1024 bits for verification, warn below 2048) and `ed25519-sha256`; canonicalisation `relaxed/relaxed` and `simple`; as built, up to 5 signatures of the `From` domain are verified, or up to 3 others when it has none (for the record only), none with more than 100 signed header names.
### 4.3 DMARC (RFC 7489)
Organisational domain found by DNS tree walk (RFC 9989, as `mail-auth` does it; no public suffix list is embedded, D-159); aggregate reports not sent in the first release (cut); failure reports not sent.
### 4.4 Outbound DKIM
Brevo signs the relayed mail with the domain's DKIM keys (CNAME records shown in the dashboard checklist per subdomain). If the relay is ever replaced by direct delivery, signing moves into the server (Ed25519 plus RSA dual signing); that is a later stage and not part of the first release.
### 4.5 ARC (RFC 8617)
Validate, do not seal, in the first release; used only for the Cloudflare forwarding trust rule in 1.2.

## 5. IMAP (port 993, implicit TLS), RFC 3501 with extensions
### 5.1 Capabilities advertised
`IMAP4rev1 UIDPLUS IDLE NAMESPACE UNSELECT LITERAL+ SPECIAL-USE CHILDREN MOVE ENABLE ID AUTH=PLAIN` (`LOGINDISABLED` is never needed on 993). Not advertised in the first release: CONDSTORE/QRESYNC (7162; Apple Mail and Thunderbird work without), QUOTA (9208), SORT/THREAD, COMPRESS, LIST-EXTENDED, ESEARCH, METADATA, ACL, BINARY, CATENATE, NOTIFY. They are added in the order listed in 5.4 if real clients need them.
Port 143 is not opened; STARTTLS on IMAP is not offered.

### 5.2 Commands
| Group | Commands |
|---|---|
| Any state | CAPABILITY, NOOP, LOGOUT, ID |
| Not authenticated | LOGIN, AUTHENTICATE PLAIN (SASL-IR accepted) |
| Authenticated | SELECT, EXAMINE, CREATE, DELETE, RENAME, SUBSCRIBE, UNSUBSCRIBE, LIST, LSUB, STATUS, APPEND, NAMESPACE, ENABLE, IDLE |
| Selected | CHECK, CLOSE, UNSELECT, EXPUNGE, UID EXPUNGE, SEARCH, UID SEARCH, FETCH, UID FETCH, STORE, UID STORE, COPY, UID COPY, MOVE, UID MOVE |
Responses: untagged `EXISTS`, `RECENT`, `EXPUNGE`, `FETCH` (flag changes), `FLAGS`, `LIST`, `LSUB`, `STATUS`, `SEARCH`, `CAPABILITY`, `NAMESPACE`; response codes `UIDVALIDITY`, `UIDNEXT`, `UNSEEN`, `PERMANENTFLAGS`, `READ-WRITE`, `READ-ONLY`, `TRYCREATE`, `APPENDUID`, `COPYUID`, `ALREADYEXISTS`, `NONEXISTENT`, `AUTHENTICATIONFAILED`.

### 5.3 What each needs (exact subset)
- **FETCH items:** `FLAGS UID INTERNALDATE RFC822.SIZE ENVELOPE BODYSTRUCTURE BODY BODY[...] BODY.PEEK[...] RFC822 RFC822.HEADER RFC822.TEXT`; sections `HEADER`, `HEADER.FIELDS`, `HEADER.FIELDS.NOT`, `TEXT`, `MIME`, numeric part paths; partial `<offset.count>`. The macros `ALL`, `FAST`, `FULL`.
- **SEARCH keys:** `ALL ANSWERED DELETED DRAFT FLAGGED SEEN UNSEEN UNANSWERED UNDELETED UNDRAFT UNFLAGGED NEW OLD RECENT KEYWORD UNKEYWORD BEFORE ON SINCE SENTBEFORE SENTON SENTSINCE LARGER SMALLER FROM TO CC BCC SUBJECT BODY TEXT HEADER UID` plus sequence sets, `NOT`, `OR`, parenthesised lists. Charset `UTF-8` and `US-ASCII` only.
- **Flags:** `\Seen \Answered \Flagged \Deleted \Draft` and user keywords (PERMANENTFLAGS `\*`). `\Recent` is never set: every mailbox reports `RECENT 0`, so `SEARCH NEW` and `RECENT` find nothing (IMAP4rev2 drops the flag; `imaptest`'s complaints about it are the only ones its run ignores).
- **Special-use folders:** `\Inbox`, `\Sent`, `\Drafts`, `\Trash`, `\Junk`, `\Archive` created on account creation so clients do not have to guess; names fixed (`INBOX`, `Sent`, `Drafts`, `Trash`, `Junk`, `Archive`), hierarchy delimiter `/`.
- **UIDs:** per-folder UIDVALIDITY (32-bit, creation time) and monotonic UIDs, never reused; a folder rename keeps UIDVALIDITY (rename of INBOX is not supported).
- **IDLE:** a change broadcast per account in-process; clients get `EXISTS` and `EXPUNGE` within 1 s; the server sends a keepalive `* OK Still here` every 29 min and drops idle connections after 30 min of silence outside IDLE and 60 min inside.
- **APPEND:** literals via `LITERAL+`, size limit as in section 8, fsync before the tagged `OK`; `\Seen` handling and internal date honoured (clients store Sent items with APPEND).
- **EXPUNGE and MOVE:** atomic in the index (one transaction), file removal after commit; a crash leaves a file without an index row, which the startup scan removes.
- **Command syntax (our own parser, D-167):** strict. A command is one command ending in CR LF (a bare LF is refused); literals cannot hold NUL; search keys nest at most 9 deep; `AUTHENTICATE` data is canonical base64. Commands of extensions not offered (`STARTTLS`, `COMPRESS`, `QUOTA`, `SORT`, `THREAD`, `BINARY` items and `~{n}`) are answered `BAD command not understood`. A `{n}` literal is asked for with `+ ready`; an `APPEND` over the size limit that waits is answered `BAD message too large`. Replies write names in canonical form (atom where possible) whatever form the client used.

### 5.4 Cut or deferred, with the trigger to add
| Feature | Trigger |
|---|---|
| CONDSTORE/QRESYNC | A client is slow on large folders |
| QUOTA | A client needs to show usage |
| SORT/THREAD, ESEARCH | A client sends them (Outlook desktop probes them) |
| Server-side Sieve | Not planned |
| Full-text search index | Only if SEARCH BODY is too slow on real data (data is 1.6 MB today) |

## 6. Client matrix
| Client | Needs | Test |
|---|---|---|
| Thunderbird (desktop) | IDLE, UIDPLUS, NAMESPACE, SPECIAL-USE, LIST-EXTENDED optional | manual script plus protocol log |
| Apple Mail (macOS, iOS) | UIDPLUS, IDLE, MOVE, ID, BODYSTRUCTURE fidelity; probes CONDSTORE | manual |
| Gmail app (IMAP account) | IMAP over 993 plus SMTP 587 `LOGIN`/`PLAIN`; folder mapping by SPECIAL-USE | manual |
| K-9 Mail / Thunderbird for Android | IDLE, MOVE, partial FETCH | manual |
| Outlook (desktop and mobile) | SMTP `AUTH LOGIN`, `LOGIN` on IMAP, strict BODYSTRUCTURE, `NAMESPACE` | manual |
| Scripted | Python `imaplib`/`smtplib` suites already in `tests/maddy` plus an imaptest-style run | automated |
Which client is used by the owner today is in 10-OPEN-DECISIONS (to focus real-client time).

## 7. TLS and ACME
- rustls, TLS 1.2 and 1.3 only, modern cipher suites (no CBC, no RSA key exchange), session tickets on, OCSP stapling off. One certificate for `mail.rsalehin24.me` and one SAN list covering any mail host names; SNI selects the certificate so the dashboard (443) and mail ports share it.
- ACME (RFC 8555) with Let's Encrypt: DNS-01 through the Cloudflare API (TXT `_acme-challenge`), renewal when 30 days remain (checked every 12 h with jitter), the new certificate is swapped in memory without a restart, the old one stays until the new one validates; failures alert the owner. Staging directory used in all tests. Account key and certificate stored in the data volume, mode 0600.
- The new server requests its own certificate at first start, staging first (08-MIGRATION section 4.5); the removed system's certificate is not reused.

## 8. Limits (all configurable, defaults proposed; compare with the live Maddy values)
| Limit | Default |
|---|---|
| Max message size | the live Maddy config sets none; proposal 25 MiB (Brevo's own limit is 20 MB) |
| Max recipients per message | 50 |
| Max line length (SMTP) | 998 plus CRLF (RFC 5322), 2048 for commands |
| Max header section | 256 KiB; max header lines 1000 |
| Max MIME depth / parts | 20 / 500 |
| Concurrent SMTP connections (global / per IP) | 10 / 5 on port 25 and 587 (live Maddy: 10 concurrent, 20 per second, `all`); raise only on evidence |
| Concurrent IMAP connections (global / per account) | 60 / 15 |
| Messages per connection (port 25) | 100 |
| Command timeout / DATA timeout | 5 min / 10 min (RFC 5321 minimums) |
| Port 25: whole connection | 30 min, then `421` (added after break-testing: nobody keeps a slot for ever) |
| Port 25: commands that move no mail | 20 (`NOOP`, `RSET`, `VRFY`, `HELP`, repeated greetings); a delivered message starts the count again |
| IMAP idle / logout timeout | 30 min / 60 min in IDLE |
| Authentication failures | 5 per 10 min per IP (IPv6 /64) and account, then a doubling delay up to 1 h; sign-ins are checked one at a time |
| Submission rate per account | 100 recipients per hour, 500 per day, counted per recipient of each message (D-181; Brevo free tier is 300 sends per day: the lower of both applies) |
| Literal size (IMAP APPEND) | message size limit |
| Memory per connection | 1 MiB buffers; whole-message buffering only up to 1 MiB, larger spools to disk |
| IMAP command, outside literals | 64 KiB (added after break-testing) |
| IMAP literals | at most one over 64 KiB per command, only in `APPEND`; 256 KiB of smaller ones together; 8 KiB before sign-in. A literal the server would wait for in vain (bad tag, authentication data, `IDLE`) ends the connection |
| IMAP large uploads and replies at once | 32 MiB of message data across all connections; a client must move at least 16 KiB/s, and an upload that sends nothing for 60 s ends |
| IMAP per command | 32 different `FETCH` items (data, `ENVELOPE` and `BODYSTRUCTURE` together at most twice the message), 100 `SEARCH` keys, 500 folders per account |
| IMAP `ENVELOPE` | the first 1,000 addresses of each header, read from its first 256 KiB (added after break-testing) |

## 9. Bounce and failure rules (summary)
- Inbound reject at SMTP time (`5xx`) instead of accepting and bouncing.
- Temporary failures (`4xx`) for: relay unavailable, DNS timeout, disk full.
- Never send a bounce to a non-local envelope sender; never send a bounce for a bounce (null sender).
- Greylisting is not used (Cloudflare retries, but it delays legitimate mail for no gain on a handful of mailboxes).

## 10. Conformance and references
RFCs: 5321, 5322, 3207, 4954, 6409, 6152, 1870, 2920, 2034, 7208, 6376, 8463, 7489, 8617, 3464, 3501, 2177, 4315, 2342, 3691, 6154, 3348, 5161, 6851, 2971, 7888, 8314, 8555, 9051 (reference for later IMAP4rev2 support). Tests per command are listed in 06-TEST-STRATEGY.
