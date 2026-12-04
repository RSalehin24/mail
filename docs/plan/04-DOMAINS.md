# 04 Domains: multi-domain and subdomain mail

Status: Approved (2026-12-01, D-147)
Replaces the Maddy-specific include-file design in `docs/archive/SUBDOMAINS.md`; its DNS, Cloudflare and Brevo steps are integrated below, the include file and the `maddy.conf` edit are not.
Facts used: live inbound path and config (00-INVENTORY part C), owner scope D-134, D-135, D-138.

## 1. Goal and model
1. **1.1** Any number of mail domains: the primary `rsalehin24.me` and subdomains such as `library.rsalehin24.me` and `cloud.rsalehin24.me`, added from Settings > Domains.
2. **1.2** Each mailbox is one full address and its own account (`no-reply@library.rsalehin24.me` and `no-reply@cloud.rsalehin24.me` are different accounts, folders and passwords). No aliasing onto the primary domain.
3. **1.3** The domain is a row in the database, not a constant. Adding a domain takes effect in memory immediately (no config file, no reload, no restart).

## 2. Data model (SQLite, the new single database; see 02-ARCHITECTURE)
```
domains(
  name        TEXT PRIMARY KEY,           -- lower-case, e.g. library.rsalehin24.me
  is_primary  INTEGER NOT NULL DEFAULT 0, -- exactly one row is 1
  state       TEXT NOT NULL,              -- pending | active
  inbound     TEXT NOT NULL,              -- direct | cloudflare   (section 4)
  created     INTEGER NOT NULL,
  checked_at  INTEGER,
  last_checks TEXT                        -- JSON of the last check results
)
accounts(id INTEGER PRIMARY KEY, address TEXT NOT NULL UNIQUE, domain TEXT NOT NULL REFERENCES domains(name), ...)
```
Rules:
- The primary domain is seeded at first start and can never be removed or renamed.
- A subdomain name must be exactly `<label>.<primary>`: one label, `[a-z0-9-]`, 1 to 63 characters, not starting or ending with `-`. Reserved labels (rejected with `reserved_domain`): `mail`, `delivery`, `www`, plus any label that already has a DNS record in the zone that is not a mail record (read from Cloudflare; examples: ACME, Brevo or Google verification names) and the `_`-prefixed names.
- The address validator (`address()` in the old `shared/validation.py`) becomes: local part rules unchanged (64 characters, reserved local names `postmaster`, `abuse`, `hostmaster`, `mailer-daemon`, kept; the create route refuses them), domain must exist in `domains`. State `pending` is allowed for creating a mailbox only with an explicit override (the owner may create the box before DNS propagates); mail for a `pending` domain is accepted by the server regardless, since the state only reports DNS health.
- `DELETE` is refused while any account, retained deleted mailbox or forwarding rule uses the domain (`domain_in_use`).

## 3. How the server treats domains (replaces `local_domains`, `local_rewrites`, `submission_queue` bounce list)
| Concern | Rule |
|---|---|
| Inbound `RCPT TO` | Domain looked up in the in-memory domain set (reloaded on any domain change). Unknown domain gives `550 5.1.1`. |
| Delivery alias | `<local>@<label>.delivery.<primary>` and `<local>@delivery.<primary>` are accepted and rewritten to `<local>@<label>.<primary>` and `<local>@<primary>`. The `delivery` zone is a transport detail of the Cloudflare mode only (section 4.2). |
| Plus tags | `user+tag@domain` delivers to `user@domain` (Maddy parity). |
| `postmaster@` | Maps to the primary domain's postmaster account for every domain (Maddy parity). |
| Submission | From and Sender must equal the authenticated login; the login domain must be `active` or `pending`; unchanged otherwise. |
| Bounces | Delivered locally only if the envelope sender's domain is in the table; otherwise dropped (parity with `default_destination reject 550`). |
| Outbound relay | One Brevo relay for all domains; each sending domain must be authenticated in Brevo (section 6). |

## 4. Inbound modes per domain
The inbound route is a property of each domain, because the apex and the new subdomains have different DNS.

1. **4.1 `direct` (recommended for new subdomains).** The subdomain's MX record points at `mail.rsalehin24.me` (the VM). Senders deliver straight to port 25 of the new server. No Worker, no Cloudflare destination verification, no `delivery` alias, no Cloudflare Email Routing per subdomain. Fewer moving parts, one less hop that can fail, and the subdomain mailboxes need nothing from the Cloudflare token. Costs: spam filtering is the server's own (SPF/DKIM/DMARC, require MX, quarantine to Junk), the VM's port 25 is already public, and a sender sees our server directly.
2. **4.2 `cloudflare` (what the apex does today).** MX points at Cloudflare Email Routing, which forwards through the Worker to `<local>@<label>.delivery.<primary>`, MX on the VM. Needs per-subdomain Email Routing enabled in Cloudflare (it adds the MX and SPF records), a verified destination address per alias (one Cloudflare verification mail each, delivered to the new server), and the Worker table keyed by full address. The old Worker keys by local part only, so `no-reply@library` and `no-reply@cloud` would collide; the new Worker keys by the full recipient address and forwards to the subdomain-aware alias in the table above.
3. **4.3 The apex stays on `cloudflare`** until the owner decides otherwise (moving the apex MX to the VM is a separate T3 decision, asked in 10-OPEN-DECISIONS).
4. The domain row stores the mode; the checks and the checklist records differ per mode (section 5). Switching a subdomain's mode is a DNS change, never an automatic action.

## 5. Checks (read-only; DNS reads and local reads, no secrets)
| Check key | Passes when | Gates `active` |
|---|---|---|
| `mx` | `direct`: MX set is exactly `mail.rsalehin24.me`. `cloudflare`: MX set is the Cloudflare Email Routing hosts. | yes |
| `spf` | TXT `v=spf1` contains `include:spf.brevo.com` (and, in `cloudflare` mode, `include:_spf.mx.cloudflare.net`); a single SPF record exists (two records are an error) | yes |
| `dkim` | Brevo's DKIM records for the domain resolve (names and values as Brevo shows them; verified against Brevo's API only if a Brevo API key is stored, else only that the names exist) | yes |
| `dmarc` | Own `_dmarc.<domain>` record, or inherited from the parent (`reason: inherited`) | no (shown) |
| `routing` | `cloudflare` mode only: Email Routing enabled for the domain (needs a read token; otherwise `unknown`). Absent in `direct` mode. | no |
| `server` | The domain is in the in-memory set and the SMTP listener accepts `RCPT` for a probe address on it (local self-test, no mail sent) | yes |
| `tls` | The mail host certificate is valid for at least 14 days (shared by all domains, because MX and IMAP host names are `mail.rsalehin24.me`) | no |
`active` = every gating check is `ok`. Results are cached in `last_checks`, refreshed by the explicit check button and by a background task every 6 hours with jitter (rate limit: at least 5 s between checks per domain). A lookup failure shows `unknown`, never `fail`.

The records to add, per failing check, are generated by the server (name, type, value, priority) and shown by the UI exactly as in 01-FRONTEND section 6.3 (the check key `maddy` there is renamed `server`; 01 is updated with this document).

> **Since D-232/D-233 (7.15):** with Cloudflare connected and a Brevo API key saved, items 1 and 3 below are done by the server when the subdomain is added (no DMARC record is published; no Brevo sender is created). The checklist remains the manual path when either is missing.

## 6. The owner's checklist per subdomain (outside the application; the dashboard shows the exact values)
1. **Cloudflare DNS (always).** Add the records the dashboard shows for the failing checks: in `direct` mode: `MX <label> -> mail.rsalehin24.me` (priority 10), the SPF TXT with `include:spf.brevo.com`; the Brevo DKIM CNAME/TXT records and Brevo's domain verification record. Optional `_dmarc.<label>` TXT; otherwise the parent policy applies (verify the parent has `sp=` unset or not stricter than wanted).
2. **Cloudflare Email Routing (only `cloudflare` mode).** Email > Email Routing > Settings > Add subdomain. Cloudflare adds the three MX records and an SPF record on the subdomain itself; merge the Brevo include into that SPF record (a domain must have one SPF record).
3. **Brevo.** Senders, Domains and IPs: add the subdomain, authenticate it (DKIM, verification), then add the sender address (`no-reply@<label>.rsalehin24.me`). Required for outbound mail from that domain. Check the free-tier limit on the number of domains in the Brevo account (not verified here).
4. **No token change.** The manual path needs no new secret. An optional later step lets the app create the DNS records itself with a Cloudflare token scoped to DNS edit for the zone (the same token the ACME DNS-01 and the boot IP update need); it is a separate decision (10-OPEN-DECISIONS).
5. **First test, with the owner present:** a mail in (from an outside account) and a mail out (to an outside account) per subdomain, headers checked for SPF, DKIM and DMARC pass.

## 7. API (shapes are fixed in 01-FRONTEND section 6.3; this is the server behaviour)
| Endpoint | Behaviour |
|---|---|
| `GET /api/domains` | List with checks and records; computed from the cache (no DNS lookup on the request path). |
| `POST /api/domains` `{name}` | Guard: session, `confirmed` (password). Validate (section 2), insert `pending`, refresh the in-memory set, run the checks once in the background; returns the domain object. Errors `invalid_domain`, `reserved_domain`, `domain_already_exists`. |
| `POST /api/domains/{name}/check` | Re-run checks now (rate limited); returns the object. |
| `DELETE /api/domains/{name}` | Guard: `confirmed`, `recent`. Refused for the primary (`domain_primary`) and when in use (`domain_in_use`). Removes the row; in `cloudflare` mode also removes the Worker table entries. |
Mailbox creation takes the full address (`POST /api/accounts` keeps its shape; the dialog sends `username@domain`), the domain must exist; an extra field `override_pending` (boolean) allows a `pending` domain.

## 8. Interaction with other features
- **Forwarding** (to an outside address): native in the new server (re-queue through the relay with a loop limit), per full address; the Cloudflare Worker is used only for inbound routing in `cloudflare` mode and no longer for outside forwarding. The `mail@` and `website@` legacy rules (forward straight to Gmail) are listed in 10-OPEN-DECISIONS for keep or drop.
- **Backups and restore:** the domain table is in the same SQLite database as accounts, so a restore brings the domain set back; the restore test uses two domains.
- **Delivery history, monitors, alerts:** unchanged; per-domain breakdown is a later nicety, not in the first release.
- **No interim on Maddy** (D-141, and Maddy is removed, D-145): subdomain mail arrives with the new server.

## 9. Tests
Unit: name validation table (labels, reserved, length, uppercase), address validation with a domain set, alias rewrite table (`delivery`, subdomain alias, plus tag, postmaster). Property: rewrite then parse is idempotent. Integration: the domain API contract (golden JSON shared with the frontend tests), mailbox creation on two domains, deletion guards. Differential: the same inbound corpus delivered to `library` and `cloud` boxes stays separate. Live (owner-approved, per subdomain): mail in and out.
