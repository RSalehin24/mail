# 11 Product: one install per customer, setup on the IP, webmail (R9)
Status: Approved (D-239, D-240, 2026-12-05).

## 1. Goal
Sell the mail server to small companies (10 to 20 employees, owner 2026-12-05) as one install
per customer: each runs the single static binary on their own free-tier VM with their own free
Cloudflare, Brevo and R2 accounts, so running cost stays at zero for each customer. Everything
is set up from the browser; nobody edits files on the server.

## 2. What a customer does
1. Creates a free-tier VM (e2-micro, Standard network tier) and runs one install command
   (downloads the binary, creates the `mailadmin` user and unit, starts it).
2. Opens `https://<VM IP>` (self-signed certificate; the page shows its fingerprint, and the
   install command prints the same fingerprint and a one-time setup code).
3. The setup wizard, step by step:
   1. Owner account: email, master password, authenticator (as today's first-run setup).
   2. Domain and Cloudflare token: the server finds the zone, creates the A records
      `mail.<domain>` and `admin.mail.<domain>` (pointing at the VM's IP).
   3. Certificate: ACME DNS-01 (7.1) for both names.
   4. Mail records: MX to `mail.<domain>`, SPF, DMARC if missing (7.15 for the primary).
   5. Brevo: SMTP login and key (sending) and API key (domain authentication, credits).
   6. Backups (optional): R2 endpoint, bucket and key, backup password with a "write it
      down" step.
   7. Finish: the dashboard moves to `https://admin.mail.<domain>`; access by IP is closed.
4. Creates mailboxes; employees use webmail at `https://mail.<domain>` or any mail app.

## 3. Server changes
1. **Settings in the database, not `config.toml`.** The file keeps only what the process needs
   before the database opens (data directory, listen addresses). Domain, host names, Cloudflare
   zone and token, Brevo, backup bucket and keys move into the database, sealed where secret.
   A running server applies changes without a restart where it can (listeners on 25, 587, 993
   and 443 are always bound; they refuse service until setup is finished).
2. **Setup mode.** Until the wizard finishes: 443 serves only the wizard, answering any host
   or the bare IP, with a self-signed certificate made at start (rcgen); 25, 587 and 993 refuse
   politely. After it finishes: 443 routes by host name (`admin.mail.<domain>` to the
   dashboard, `mail.<domain>` to webmail); anything else, including the bare IP, is refused.
3. **Dynamic IP.** The boot update (7.11) keeps both A records on the VM's address.
4. **Certificates.** One certificate with both names, renewed by 7.1.

## 3a. How setup works in the code (D-242, refines section 2 step 3)
1. **Setup mode** (no site in the database or the file): 443 serves one form, guarded by the
   one-time code from `mailadmin bootstrap`: owner email, domain, postmaster name. Saving it
   stores the site and restarts the server (exit status 75, which the unit restarts).
2. **Configured, not finished:** the normal dashboard runs and also answers on the IP with a
   self-signed certificate until a real one exists. The owner does the first-run setup
   (password, authenticator), then a **Setup checklist** page leads through screens that
   already exist: Settings → Cloudflare DNS, the certificate (new action), the primary
   domain's mail records (7.15 extended to the primary), Settings → Outgoing mail provider,
   backups (new form, optional with a warning).
3. **Finish:** IP access is turned off; only `admin.mail.<domain>` and `mail.<domain>` answer.

## 4. Webmail (mail.<domain>)
Mailbox users sign in with their mailbox address and password (the same throttles as IMAP).
The page talks to the store through a small JSON API, not IMAP.
1. Inbox list with paging, unread, star and labels; conversation view.
2. Reading: plain text, or HTML inside a sandboxed frame (no scripts, no forms) under a
   content policy that blocks remote content; remote images stay off until the user allows
   them once per message. Attachments download one by one.
3. Compose, reply, reply all, forward, drafts, attachments (size cap); sending goes into the
   same queue as SMTP submission, so the From checks and Brevo relay are shared.
4. Folders (Inbox, Sent, Drafts, Junk, Trash, Archive) and labels (IMAP keywords, so mail apps
   see them too); move, delete, mark read.
5. Search: sender, recipient, subject and body through a full-text index in SQLite (to be
   checked: the bundled SQLite's FTS5).
6. Live updates while the page is open (server-sent events from the store's change feed).
7. Settings: password change, display name, signature.

## 4a. Webmail design (10.4, D-249)
1. **Store (migration 15):** `message_index` (one row per message: from name and address, to,
   subject, date, snippet, has attachments, thread key from Message-ID/References), an FTS5
   table `message_search` (subject, people, body text; rowid = message id), `labels`
   (per account; a label on a message is the IMAP keyword of that name, so mail clients
   show it and it moves with the message). Rows go with their message (foreign keys cascade).
2. **Indexer (web crate, mail-parser):** fills missing index and search rows from the message
   files: on demand when a list is read, and in the background after deliveries (the store's
   change feed). Delivery paths stay unchanged; an unindexed message shows once indexed.
3. **Sign-in:** mailbox address and password (the same hasher and per-account throttle as
   IMAP), a session cookie on `mail.<domain>` only (host-only `__Host-` cookie), its own
   `webmail_sessions` table (hashed tokens, idle and absolute expiry), CSRF token as the
   dashboard. A disabled or deleted mailbox ends its sessions.
4. **API (`/api/webmail/...`, webmail host only):** folders with unread counts; list (folder,
   label or search; paged; newest first); message (headers, text, attachments list); the HTML
   body from a separate URL with `Content-Security-Policy: sandbox; default-src 'none';
   style-src 'unsafe-inline'; img-src data:` (remote images only when the user allows them,
   through `img-src https:` on that one response); attachment download
   (`Content-Disposition: attachment`, `nosniff`); flags (read, star); move, delete (to
   Trash, then for good); labels (create, rename, delete, add, remove); compose, reply,
   forward, drafts, attachments (size cap = submission's), sending through the same queue and
   From check as SMTP submission, with a copy in Sent; live updates by server-sent events.
   Built as `/api/webmail/...` (D-251): `login`, `logout`, `session`, `mailbox`, `events`,
   `messages` (`?folder=`, `?label=` or `?q=`), `messages/{id}` (GET, PATCH flags, DELETE),
   `messages/{id}/html`, `messages/{id}/move`, `messages/{id}/attachments/{n}`,
   `messages/{id}/labels/{label}` (PUT, DELETE), `labels`, `labels/{id}`, `send`, `drafts`,
   `uploads` (raw bytes, D-252; `send` and `drafts` take upload ids as `attachments`),
   `messages/{id}/conversation`, `settings` (GET, PATCH), `password` (D-255),
   `labels/{id}/senders` (D-260), `login/code`, `security`, `connection`, `two-step/begin`,
   `two-step/enable`, `two-step/disable`, `recovery-codes`, `app-passwords` (D-261, D-262);
   dashboard `accounts/{email}/two-step/reset`.
5. **UI:** the same design system, a three-pane layout on desktop (folders, list, message),
   one pane at a time on phones.

## 5. Free-tier limits for 10 to 20 users (the customer should know these)
| Limit | Free amount | What it means |
|---|---|---|
| Memory | 1 GB | enough; the server uses about 11 MB idle (measured 2026-12-05) |
| Disk | 30 GB | about 1 to 1.5 GB of mail per user for 20 users |
| Outgoing mail (Brevo) | 300 per day | about 15 a day each for 20 users |
| Network egress (Google) | 1 GB a month | the tightest: webmail pages, downloaded attachments and phone IMAP syncs count; heavy users go over and pay about USD 0.12 per GB |
| Backups (R2) | 10 GB | enough for one install |
Incoming traffic is free. The dashboard shows egress and Brevo use against these limits.

## 6. Order of work (PLAN-TREE section 10)
1. Settings in the database; `config.toml` reduced (migration from today's file).
2. Setup mode on the IP and the wizard (owner, domain, Cloudflare, certificate, records,
   Brevo, backups, finish and IP lock).
3. Host routing on 443 (dashboard and webmail).
4. Webmail API and UI (sections 4.1 to 4.7), with browser checks and a security review of the
   HTML reading path.
5. Install command and customer guide; a clean-VM install test.
6. Then rsalehin24.me moves to the product build (its keys are already in place).

## 7. Owner answers and what stays open
1. Backups may be skipped in the wizard; the dashboard warns until they are set (D-240).
2. Free-tier usage is shown as numbers with a warning at 80 % (D-240).
3. Open: the product name, and whether the customer guide is in English only.
