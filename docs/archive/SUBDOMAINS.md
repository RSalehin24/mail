# Subdomain mail (library, cloud, ...): plan

Status: plan only (D-134). No code, DNS, Cloudflare, Brevo or VM change has been made. Tier T3 (mail path, DNS, Maddy config).

## Goal
Mailboxes such as `no-reply@library.rsalehin24.me` and `no-reply@cloud.rsalehin24.me`, with more subdomains added later by the owner.

## What blocks it today (inspected 2026-12-01)
- `shared/validation.py`: one `DOMAIN`; `address()` rejects any other domain (API and helper both call it).
- `frontend/src/MailboxDialogs.tsx` / `api.ts`: the dialog appends one fixed domain.
- Live Maddy config: `local_domains = rsalehin24.me delivery.rsalehin24.me`; `local_rewrites` maps only `delivery.` back to the main domain; `submission_queue` bounce accepts only `rsalehin24.me`.
- `helper/cloudflare_forwarding.py` `validate_configuration` accepts only the one domain; `backend/dns.py` MX check uses the one domain.
- Inbound path: Cloudflare Email Routing, then the Worker `mail-admin-incoming`, then `<local>@delivery.rsalehin24.me`, rewritten to `<local>@rsalehin24.me`. The local part alone is kept, so `no-reply@library` and `no-reply@cloud` would collide. The delivery alias must carry the subdomain (for example `no-reply@library.delivery.rsalehin24.me`, or a `no-reply.library@delivery...` form).
- Outbound: Brevo relay. Each sending subdomain must be authenticated in Brevo (DKIM, SPF, verified sender) or mail is rejected or spam-foldered.

## Proposed design
1. One list of mail domains in a single place (`shared/validation.py`), primary first; `address()` accepts any listed domain; the owner's list is the only edit needed to add a subdomain in code.
2. Mailbox identity stays the full address; no cross-domain aliasing (each subdomain mailbox is its own Maddy account).
3. Maddy: generate `local_domains` and the rewrite rule from the list; keep the `delivery` rewrite subdomain-aware.
4. Forwarding and Cloudflare sync: delivery alias per full address; Worker routes by full address.
5. Dashboard: the create dialog gets a domain selector (the domain list from the API); mailbox lists show the full address (already the case).
6. Per subdomain, outside the repo: Cloudflare Email Routing enabled for the subdomain (adds MX and SPF there), Brevo domain authentication (DKIM/SPF records), DMARC inherited from the parent record (verify).

## Order, with gates
1. Code and unit/integration tests in the repo (T2). Real-Maddy suite for the multi-domain config. No deploy.
2. Restore point: verified backup plus rollback script. Owner approval to deploy (T3).
3. Per subdomain: DNS/Cloudflare/Brevo changes, each approved, then a live test mail in and out.

## Rollback
Previous image and `maddy.conf` copy retained; new subdomain DNS records can be removed without touching the main domain.

---

# Design (backend and frontend), 2026-12-01 (D-135)

Owner answers: first subdomains `library` and `cloud`, more later; subdomains are added from a proper dashboard screen; tell the owner every Cloudflare (and other outside) change. Design only; nothing is built yet.

## Principles
- A "mail domain" is a stored row, not a constant. The primary `rsalehin24.me` is always present and cannot be removed.
- The dashboard changes only what it already controls (its state database, Maddy config include, Maddy reload). It never edits DNS or Brevo (it holds no token for either); it shows exact records and verifies them by DNS reads.
- Every address is stored and shown as the full address. Each subdomain mailbox is its own Maddy account (no aliasing onto the main domain).

## Backend
1. **Domain table** in the state database: `mail_domains(name PRIMARY KEY, state, created)`; `state` is `pending` (added, checks failing) or `active` (all required checks pass). One migration, versioned like the existing ones.
2. **Validation** (`shared/validation.py`): `DOMAIN` stays as the primary; `address()` takes the allowed names from an injected provider (default: primary only), so helper and API validate against the same list. A new `mail_domain()` accepts only `<label>.rsalehin24.me` (one label, `[a-z0-9-]`, 1 to 63 characters, not `mail`, `delivery`, `www`, or any existing record name such as the Brevo/ACME ones).
3. **Maddy config**: one-time T3 edit of the live `maddy.conf`: replace the fixed `$(local_domains)` line with `import /data/mail-domains.conf`, a file the dashboard owns (same pattern as `/data/submission-relay.conf`). Generated content: `$(local_domains) = rsalehin24.me delivery.rsalehin24.me library.rsalehin24.me ...`. Maddy reloads itself after a change (D-089; to be re-checked for an include file). The bounce `destination` list in the submission queue is generated from the same list.
4. **Inbound path fix**: the Worker and the delivery alias must keep the subdomain, or `no-reply@library` and `no-reply@cloud` collide. Proposed alias: `no-reply@library.delivery.rsalehin24.me`, with the Maddy rewrite `^(.+)@([a-z0-9-]+)[.]delivery[.]rsalehin24[.]me$` to `$1@$2.rsalehin24.me`. The existing `local@delivery.rsalehin24.me` aliases keep working unchanged. `validate_configuration` accepts the domain list instead of one name.
5. **Domain API** (`backend/routes_domains.py`, same auth dependencies as other routes):
   - `GET /api/domains`: list with per-check status.
   - `POST /api/domains` (`confirmed`): add; validates, stores `pending`, writes the include file, reloads Maddy.
   - `POST /api/domains/{name}/check`: re-run the DNS checks.
   - `DELETE /api/domains/{name}` (`confirmed`, `recent`): refused while any mailbox uses it; removes the row and the include entry.
6. **Checks** (read-only DNS and local reads, no secrets): MX of the subdomain (the three Cloudflare Email Routing hosts), SPF TXT contains the Cloudflare and Brevo includes, Brevo DKIM records present, DMARC reachable (own record or inherited from the parent), Maddy knows the domain (local), Cloudflare routing enabled for it (existing forwarding token, read-only). `active` needs MX + SPF + DKIM + Maddy.
7. **Mailbox creation** takes the full address; the domain must be `active` (a `pending` domain can be chosen only with an explicit override, so the owner can create the box before DNS propagates).
8. **Backups and restore**: the domain table lives in the state database already covered by backups; restore re-writes the include file from the table. Backup/restore tests get a second domain.

## Frontend (minimal edits here; the full visual design belongs to the owner's Figma session, planning/FIGMA-BRIEF.md)
- **Settings > Domains** (new tab): a list of domain rows. Each row shows the name, a status chip (Pending or Active, green when active) and a row of check icons (MX, SPF, DKIM, DMARC, Maddy, Routing) with tooltips; a failing icon expands to the exact record to add (name, type, value, Copy button). Button: `Add Domain` (Title Case, green).
- **Add Domain dialog**: one field `Subdomain` with the suffix `.rsalehin24.me` shown, password-only confirmation like other operations. After saving, the row opens on the checklist.
- **Create Mailbox dialog**: gets a `Domain` select (primary first) next to the username prefix; helper text shows the full address.
- **Mailboxes, History, Forwarding**: show the full address (already stored that way); no layout change.
- Copy: short, graphics over sentences, no new library.

## Outside changes the owner must do (per subdomain, I will show the exact values in the dashboard checklist)
1. **Cloudflare, Email Routing**: Email > Email Routing > Settings > Add subdomain (for `library`, then `cloud`). Cloudflare adds the three MX records and the SPF record on the subdomain itself. Needed for inbound mail.
2. **Cloudflare, DNS**: add the Brevo records for the subdomain (DKIM CNAME/TXT shown by Brevo; the SPF on the subdomain must contain both `include:spf.brevo.com` and `include:_spf.mx.cloudflare.net`, so merge it with the record Cloudflare created). Optional: a `_dmarc` record for the subdomain; otherwise the parent policy applies.
3. **Brevo**: Senders, Domains and IPs: add `library.rsalehin24.me` (and `cloud...`), authenticate it, add the sender `no-reply@library.rsalehin24.me`. Required for outbound mail; Brevo's free tier allows several domains (to be checked in the Brevo account).
4. **Cloudflare token**: none needed for the manual path. Optional later: extending the forwarding token so the dashboard can add subdomain routing and DNS records itself (a secret and scope change, separate decision).

## Build order and gates
1. Backend: table, validation, include-file generator, API, checks, tests (T2). Two-domain real-Maddy test.
2. Frontend: Domains tab, Create Mailbox select, tests and `make browser` (T1).
3. T3 step, owner approval needed: restore point, one-time `maddy.conf` edit, forwarding worker and alias change, deploy with a rollback script.
4. Live, per subdomain: owner does the outside changes, dashboard checklist turns green, live test mail in and out (owner approval).

## Open points to settle at build time
- Whether Maddy reloads on a change to an included file (test first; fall back to the existing restart path).
- Exact alias form for the Cloudflare destination address of subdomain mailboxes (needs one Cloudflare verification mail per new alias, as today).
