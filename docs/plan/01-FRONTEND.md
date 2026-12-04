Status: Approved (2026-12-01, D-143)

# 01 Frontend: analysis and subdomain-management spec

Date: 2026-12-01. Scope: the React/MUI app in `frontend/` stays; only subdomain management is added. This file lists what exists, what the Rust binary must provide, and the exact frontend changes. Source was only read; nothing was built or changed.

Checks run (read-only, no install): `npm run lint` exit 0, `npm run typecheck` exit 0 (Node v26.13.1 here, `engines` asks for `>=24 <25`). Not run: `npm run test:reads` (writes `build/read-tests/`), `make browser` (needs Docker build, a Chrome path, writes `build/`).

## 1. What exists today

### 1.1 Stack and size
- React 19.3.1, MUI 9.5.0 (Emotion), Vite 8.3.8, TypeScript 7.0.2. No router, no state library, no test framework, no web fonts, no external network calls (grep of the built JS shows only doc-URL strings).
- 40 source files, about 3 500 lines in `frontend/src/` (long lines, dense style). `frontend/vite.config.*` does not exist: Vite defaults, hashed names, no source maps.
- Built output (`frontend/dist`, from 25 Nov, stale but representative): `index.html`, `assets/index-<hash>.js` (720 KB, 215 KB gzip), `assets/index-<hash>.css` (6.9 KB), `favicon.svg`, `icon.svg`, `manifest.webmanifest`. Entry is one external `<script type="module" crossorigin>`: no inline script, no `eval`.

### 1.2 Pages and routing
Own tiny router (`navigation.ts`: `navigate()` + `popstate`, `usePath()`); `App.tsx` maps the path to a view. Every route is a client route served by `index.html`.

| Path | Component | Notes |
|---|---|---|
| `/` | `Overview` | stat cards from `/accounts`, `/diagnostics` |
| `/mailboxes` | `Dashboard` | table + cards, search, filter chips, pagination, create/reset/delete |
| `/mailboxes/{encodeURIComponent(email)}/{details,configuration,connections}` | `MailboxPage` | `%40` stays encoded in the URL |
| `/forwarding`, `/incoming` | `Forwarding`, `IncomingDelivery` | share `useForwarding` |
| `/outgoing` | `OutgoingDelivery` + `SenderVerification` | |
| `/deleted?tab=` | `DeletedMailboxes` (+ `RecoverySettings`) | tabs Deleted, Protected, Configure |
| `/backups` | `BackupSettings` | read-only; tabs Overview, Backups, Logs |
| `/server` | `ServerPage` | 1 s telemetry loop, charts |
| `/settings?tab=` | `SettingsView` | tabs `security`, `outgoing` (`?tab=` kept with `history.replaceState`); legacy `?tab=deletion|protected|backups` redirect |
| anything else | "Page not found" alert | |

Shell: left rail on >= 900 px, drawer on phones (`Navigation.tsx`, one list for both), top bar, `ThemeToggle` (system/light/dark, MUI keeps it in `localStorage` under `mui-*`).

### 1.3 State handling
- No global store. Each page holds `useState`, loads in `useEffect`, and shows the previous value from `cached<T>(path)` on first paint.
- `api.ts` is the whole data layer: read cache keyed by path, in-flight de-duplication, two lanes (primary max 2 concurrent GETs, `/telemetry` 1 on its own lane), `epoch` counter so a session change aborts and clears everything, any request with a body clears the whole cache (logout, login, auth, security, setup paths also abort in-flight reads).
- `App` owns three cross-cutting dialogs through `authorize(operation)`: `ConfirmPassword` (on `password_confirmation_required`), `Reauthenticate` (on `recent_authentication_required`), `RecoveryCodes`; the failed operation is retried after the dialog succeeds. Toasts via one `Snackbar`.
- Browser storage: only MUI theme keys. The Chrome test asserts nothing else is stored.
- Refresh behaviour: `/accounts` every 15 s on Mailboxes; `/forwarding` + `/accounts` every 15 s (`useForwarding`); `/telemetry` loop every 1 s on Server (`setTimeout` chain, min 100 ms gap); `/diagnostics` every 60 s on Server; delivery history and others on demand. A GET that gets `503` with `work_overloaded` or `work_unavailable` (or a non-JSON 503) is retried once after 1 s.

### 1.4 Build and serving today (Python)
- `Dockerfile`: node stage `npm ci --ignore-scripts && npm run build` (`tsc --noEmit && vite build`), copy `dist` to `/app/static`; `frontend/src` is also copied into the runtime image for evidence tooling.
- `backend/main.py`: `/assets` mounted with Starlette `StaticFiles` (ETag and Last-Modified, no `Cache-Control`); `GET /{path}` fallback: `favicon.svg`, `icon.svg`, `manifest.webmanifest` served with `public, max-age=3600`; a last segment containing `.` returns 404 `asset_not_found` unless the path starts with `mailboxes/`; everything else returns `index.html` with `Cache-Control: no-cache`; missing `index.html` returns 503 `frontend_unavailable`; `/api/*` unknown returns JSON 404 `api_not_found`.
- `backend/boundary.py` on every response: `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Request-Id`, CSP `default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'`; `/api/*` also `Cache-Control: no-store`. `style-src 'unsafe-inline'` exists because Emotion injects `<style>`. `img-src data:` exists because the TOTP QR is a `data:image/svg+xml;base64,...` URI.
- Request guard (also boundary): `Host` must equal the configured origin's host and the scheme must match (else 400 `invalid_host`); state-changing methods need `Origin` equal to the origin (403 `invalid_origin`) and `Content-Type: application/json` (415 `json_required`); body limit 65 536 bytes (413 `body_limit_exceeded`); admission cap (503 `work_overloaded`, `Retry-After: 1`). This is the only CSRF defence (plus the cookie).

## 2. API contract the frontend uses

### 2.1 Conventions the Rust server must keep
- Base `/api`, JSON only. Reads are `GET`. `api(path, body, method)` turns "no body" into a GET, so every POST, PUT, PATCH and DELETE the UI makes sends a JSON body (`{}` at least). A DELETE therefore carries a body; the Rust server must accept it.
- Errors: HTTP status plus `{"error": "<snake_case code>", "request_id": "<uuid>", "operation_id"?: "<uuid>"}`. The UI shows `errorMessage(code)`: a fixed map, else the code with `_` turned to spaces and capitalised ("account_not_found" becomes "Account not found."). So every code is user-visible: keep existing codes, and add friendly entries for new ones (6.6).
- Codes the UI branches on (do not rename): `authentication_required` (401, ends the session), `recent_authentication_required` (403, opens Reauthenticate), `password_confirmation_required` (403, opens ConfirmPassword), `authentication_failed` (401; message depends on path: `/login`, `/security/reauth`, `/security/confirm` say "Invalid master password", all others "Invalid verification code"), `work_overloaded`/`work_unavailable` (503, one GET retry), `rate_limited`.
- Request bodies are closed schemas today (`extra="forbid"`, strict types): unknown fields give 422 `invalid_request`. Integers must be integers (`revision`, `policy_revision`, `port`). Rust: `deny_unknown_fields`, no lenient coercion.
- Cookie `__Host-mail_admin`: `Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200`, set by `/2fa/verify`, cleared by logout and the security changes that revoke sessions. No token in JS.
- Grants: `confirmed` = password confirmation (`/security/confirm`) or full re-auth within 300 s; `recent` = full re-auth (password + second factor) within 300 s.
- `GET /api/accounts/{email}` receives an encoded path segment (`cloud%40rsalehin24.me`); the router must percent-decode it.

### 2.2 Endpoints
"Guard" is the backend dependency: A authenticated, C confirmed, R recent. Bodies and replies are the shapes the TypeScript expects (`api.ts` and call-site types); helper-backed replies are pass-through and are specified in the backend plan.

| Method and path | Guard | Request | Response | Used by |
|---|---|---|---|---|
| GET `/status` | none | | `{status:"ok"}` | test harness only |
| POST `/setup` | none | `{token}` or `{token,password,code}` | `{secret,uri,qr}` then `{recovery_codes:[5],initialized:true}` | AuthView |
| POST `/login` | none | `{email,password}` (email is the fixed admin address) | `{challenge,email_otp_available}` | AuthView |
| POST `/2fa/verify` | none | `{challenge,factor:"totp"|"email"|"recovery",code}` | `{authenticated:true}` + cookie | AuthView |
| POST `/2fa/send-otp` | none (reauth needs cookie) | `{challenge,purpose:"login"|"reauth"}` | `{state:"sent",expires_in:"300",resend_after:"60"}` (strings) | AuthView, Reauthenticate |
| GET `/session` | A | | `{authenticated:true}` | App boot |
| POST `/logout` | A | `{}` | `{revoked:true}` | App |
| POST `/security/confirm` | A | `{email,password}` | `{grant_seconds:300}` | ConfirmPassword |
| POST `/security/reauth` | A | `{email,password}` | `{challenge,email_otp_available}` | Reauthenticate |
| POST `/security/reauth/verify` | A | `{challenge,factor,code}` | `{grant_seconds:300}` | Reauthenticate |
| POST `/security/password` | R | `{password}` | `{revoked:true}`, cookie cleared | SecuritySettings |
| POST `/security/recovery-codes` | R | `{}` | `{recovery_codes,revoked:true}`, cookie cleared | SecuritySettings |
| POST `/security/totp` | R | `{}` then `{code}` | `{secret,uri,qr}` then `{recovery_codes,revoked:true}` | SecuritySettings |
| GET, PUT `/security/email-authentication` | A, R on PUT | `{enabled}` | `{enabled,delivery_verified,available,sender,recipient}` | SecuritySettings |
| GET `/accounts` | A | | `Mailbox[]` (`email,display_name,notes,status,created,credentials_present,storage_present,outbound_readiness,sender_tests?,...`) | many, polled 15 s |
| GET `/accounts/{email}` | A | | `Mailbox` | MailboxPage |
| POST `/accounts/create` | A | `{request_id,email,password,display_name,notes}` | `{state,warning,request_id}` (`state:"complete"` is success) | PasswordDialog |
| POST `/accounts/{email}/password` | C | `{request_id,password}` | `Outcome` | PasswordDialog |
| PATCH `/accounts/{email}/metadata` | C | `{display_name,notes}` | ignored | MailboxDetails |
| GET `/accounts/{email}/config` | A | | `{incoming,outgoing}` each `{host,port,security,username,password}` | ClientConfig |
| POST `/accounts/{email}/test-sender` | C | `{}` | `{smtp_accepted,...}` | SenderVerification |
| GET `/settings/relay` | A | | `{configured,host,port,username,revision,otp_ready,tests[]}` | SettingsView |
| POST `/settings/relay` | R | `{host:"smtp-relay.brevo.com",port:587|465,tls_mode,username,credential?,api_key?}` | ignored (UI reloads) | SettingsView |
| GET `/settings/relay/quota` | A | | `{state,plans:[{plan,credits,credits_type}]}` | SettingsView |
| POST `/settings/relay/test` | R | `{mode:"connection"|"delivery"}` | `{connection_ok}` / `{smtp_accepted}` | SettingsView |
| POST `/relay-tests/{id}/confirm` | C | `{}` | `{...}` ignored | SendingHistory, SenderVerification, SettingsView |
| GET `/relay-tests?sender=&page=&page_size=` | A | page_size in 5,10,20,50 | `{items[],total,page}` | DeliveryHistoryPagination |
| GET `/recovery/policy` | A | | `{policy}` | RecoverySettings |
| PUT `/recovery/policy` | R | `{policy,acknowledged:true}` | `{policy}` | RecoverySettings |
| GET `/recovery/mailboxes?page=&page_size=` | A | | `{mailboxes[],next_cursor,total,page,page_size}` | DeletedMailboxes |
| POST `/recovery/delete` | C | `{request_id,email,confirmation,acknowledged,retention,policy_revision,permanent}` | `Outcome`-like | RecoveryActions |
| GET `/forwarding` | A | | `Listing` (`connection,rules[],revision,mode,keep_local`) | useForwarding, polled 15 s |
| PUT `/forwarding` | C | `{email,destination,enabled,revision}` | `Listing` | Forwarding |
| POST `/forwarding/remove`, `/retry`, `/verify`, `/verify-local` | C | `{email,revision}` / `{email,acknowledged}` / `{email}` | `Listing` | Forwarding, IncomingDelivery |
| GET `/diagnostics` | A | | `{host,dns_mx,relay,capabilities}` | Overview, Server, Mailboxes |
| GET `/telemetry` | A | | host summary `{summary:{observed_at,cpu_*,memory_*,disk_*,...},reason?}` | Server, 1 s loop |
| GET `/backups?page=&page_size=&kind=snapshots|operations` | A | | `{busy,items[],total,page,page_size,observation}` | BackupSettings |

### 2.3 Cross-check against `backend/routes_*.py`
- Every call above has a matching route and guard. Request fields match the pydantic models.
- Backend routes the UI never calls: `DELETE /api/accounts/{email}` (the UI uses `/recovery/delete`; the `DeleteDialog` component in `MailboxDialogs.tsx` that would call it is exported but never rendered), `POST /api/settings/relay/reveal` (the test asserts "Reveal outgoing key" is absent), `GET /api/recovery/mailboxes?cursor=` (UI uses `page`). Proposal: do not port these three unless the backend plan wants them; delete the dead `DeleteDialog` in the same change (T0/T1).
- The UI never reads `request_id` for display; it keeps it in `ApiError.requestId` only.
- The frontend hard-codes the admin address `rsalehin24@gmail.com` (`api.ts:1`, `components.tsx:54,82`). Out of scope here; the Rust `/login` must still accept it in the body.

## 3. Tests

### 3.1 Unit-level (`npm run test:reads`, `make reads`)
`tsc` compiles only `src/api.ts` and `src/format.ts` to `build/read-tests`, then `tools/check_reads.mjs` runs: lane limits, de-duplication, cache and abort on `clearSessionData`, `ApiError` messages, authentication message mapping, date/age formatting. No component tests exist. Gates: `make lint` (`tsc --noUnusedLocals --noUnusedParameters`), `make typecheck`.

### 3.2 `make browser`
- `make browser` = Docker build, `tools/export_frontend.py` (copies `/app/static` out of the candidate image into `frontend/dist`, records hashes in `build/frontend-export.json`), then `node tools/check_browser.mjs` (about 620 lines, no packages).
- The script reserves port 8765, spawns `.venv/bin/python tools/serve_fixture.py`, polls `GET http://localhost:8765/api/status`, launches headless Chrome (`MAIL_ADMIN_CHROME`, default is a macOS path; here `/usr/bin/google-chrome-stable`) over CDP (`tools/browser_connection.mjs`), and drives the real UI end to end. Controls are found by visible accessible name and clicked with real mouse events, so labels are part of the test contract.
- `serve_fixture.py` runs the real FastAPI app on `127.0.0.1:8765` with origin `http://localhost:8765`, fake host/helper/Maddy, synthetic telemetry, email OTP disabled, 8 mailboxes (`cloud`, `demo_user.library`, `dev_01`, `dev_02`, `library`, `mail`, `reyan`, `salehin` at `@rsalehin24.me`), forwarding configured, 14 extra protected mailboxes, 125 daily backup snapshots plus one failed operation. It writes `build/ui-fixture.json` (`password`, `totp`, `recovery_code`, `source_sha256`, `frontend_image_id`, mode 0600).
- Coverage: login with TOTP and landing on Overview; mailbox table, pagination, search, 120-row paging via `Fetch.fulfillRequest`; responsive layout at 360/768/1280 with no horizontal overflow, light and dark; create mailbox (XSS payload in notes stays inert), client config tabs, password reset with wrong then right master password; relay settings flows with re-auth by recovery code and a forced `503 work_overloaded` retry; sender verification; delete-mailbox dialog, Deleted/Protected/Configure tabs; Backups tabs and read-only assertions; Server page (1 s telemetry cadence, 4 samples, diagnostics may stay paused); Forwarding add/edit and Incoming delivery states via intercepted `/api/forwarding`; dark table-header contrast >= 4.5; nothing in `localStorage`/`sessionStorage` except `mui-*`; cookie not readable by JS; sign out.
- Also `tests/browser/test_https.py` only validates a frozen report from a separate HTTPS Chrome run (`tools/https_browser_fixture.py`); that run checks masked fields, no-store API, HttpOnly cookie, inert untrusted text.
- Lines that break when the UI changes: `settingsTabs` asserts the Settings tabs are exactly `['Security','Outgoing mail provider']`; button names `New mailbox`, `Create mailbox`, `Username prefix`, `Mailbox password` are used in `mailboxFlows`.

### 3.3 What a Rust backend must provide for `make browser`
1. The one binary in `--test-mode` (loopback only) replaces `serve_fixture.py`; start it from `check_browser.mjs` by path (`mailadmin serve --test-mode`), same readiness probe `GET /api/status` on `http://localhost:8765`.
2. Origin and Host checks configurable so `http://localhost:8765` passes; `Secure` cookie must work over plain HTTP on `localhost` (Chrome treats it as secure).
3. Same seeded data as above (names, counts, 125 snapshots, 14 protected, failed backup operation), synthetic telemetry that advances once per second, email OTP off, fake Maddy/helper/DNS/Cloudflare/Brevo behind traits (no network).
4. Writes `build/ui-fixture.json` with the same keys (`password`, `totp`, `recovery_code`, `source_sha256`, `frontend_image_id`) plus a new `recovery_codes` array (so the new Domains scenario can re-authenticate without depending on the 300 s grant from the earlier relay step). `frontend_image_id` becomes the SHA-256 of the embedded asset manifest.
5. Serves the exact assets that ship. If the assets are embedded in the binary (7.1), the fixture uses the same embedding and `export_frontend.py` plus the Docker export step are no longer needed; `make browser` becomes `npm run build`, build fixture, run script.
6. A scriptable fake DNS for the new domain checks (6.8): the fixture reads `build/fixture-dns.json` on every check, so the Chrome script can flip records from failing to passing without an extra endpoint.
7. Error-injection parity: `503 work_overloaded` responses are produced by the test through `Fetch.fulfillRequest`, so the server needs nothing special; it must still return JSON errors in the documented shape.
8. The 1 s `/telemetry` loop, a 15 s `/accounts` and `/forwarding` poll and a 60 s `/diagnostics` poll must never hit a rate limiter.

## 4. What blocks multiple domains in the frontend today
- `frontend/src/api.ts:2` `export const domain = 'rsalehin24.me'`, used only by `MailboxDialogs.tsx:5,30,43` (create builds `${local}@${domain}`; helper text `@${domain}`).
- `frontend/src/RecoverySettings.tsx:56` regex `^[a-z0-9][a-z0-9._-]*@rsalehin24\.me$` and the message "Enter a mailbox address at rsalehin24.me." (protected-mailbox form).
- `frontend/src/SettingsView.tsx:49` `useDeliveryHistory('mail@rsalehin24.me', ...)`: this is the OTP sender, a backend constant; it stays on the primary domain.
- `<title>RSalehin24 Mail`, brand text and the admin address are cosmetic or single-admin, not domain blockers.
- Everything else already uses the full address from the API (list, search, URLs `mailboxPath(email)`, forwarding, history).
- Tests: `tools/check_browser.mjs` and `tools/serve_fixture.py` use only `@rsalehin24.me` addresses (valid for the primary domain; no change needed except new scenarios). A subdomain address in a URL (`/mailboxes/no-reply%40library.rsalehin24.me/details`) already matches the route regex.
- Server side (not in this file): the new Rust server: domain table, address validation, delivery alias, DNS checks (see `04-DOMAINS.md`).

## 5. Subdomain management: screens

Principles from the owner: green theme (`primary #15803d`), Title Case button labels (theme already capitalises; new labels are also written in Title Case), graphics over sentences, tooltips for detail, short copy, minimal edits to existing files, no new library (icons from `@mui/icons-material`, already installed).

### 5.1 Settings > Domains (third tab, after "Outgoing mail provider"; appended so existing `?tab=` links keep working)
```
Domains                                              [ + Add Domain ]
+----------------------------------------------------------------+
| (globe) rsalehin24.me  [Primary]   (Active)   9 (mail icon)    |
|   MX (ok) SPF (ok) DKIM (ok) DMARC (ok) Routing (ok)    [Check] |
+----------------------------------------------------------------+
| (globe) library.rsalehin24.me      (Pending)  0               |
|   MX (ok) SPF (x) DKIM (x) DMARC (ok) Routing (ok)  [Check][Del]|
|   > Records To Add: 1 Cloudflare  2 Brevo  3 Check Again       |
|     [TXT] library.rsalehin24.me  v=spf1 ... [copy]             |
+----------------------------------------------------------------+
```
- One `Section`-style card per domain (existing `Section` in `ui.tsx`); on phones the same card stacks (name and chip on the first line, icon strip below wraps, actions in a row); no separate table, so no `desktop-table`/`mailbox-cards` split.
- Status chip reuses `StatusBadge` (`ui.tsx`): `Active` tone success, `Pending` tone warning. The primary domain also shows a small neutral `Primary` chip.
- Check strip: five icon+caption items in this order: MX, SPF, DKIM, DMARC, Routing. Icon by state: `CheckCircleOutlineRounded` green (ok), `ErrorOutlineRounded` red (fail), `HelpOutlineRounded` grey (unknown: not checked yet or DNS lookup failed). Never colour alone: icon shape differs and the accessible name is "MX: ok". Tooltip per item: what is checked and the result ("SPF: missing include:spf.brevo.com"). A sixth item "Server" (Maddy knows the domain) is rendered only when it fails.
- Mailbox count shown as icon + number with tooltip "Mailboxes on this domain".
- Actions (icon buttons with tooltips): `Check Again` (refresh icon, spinner while running), `Delete Domain` (red; hidden for the primary; disabled with tooltip "Delete its mailboxes first" when `mailboxes > 0`).
- A row with any failing check opens an expandable panel "Records To Add": a three-step graphic (1 Cloudflare, 2 Brevo, 3 Check Again; icons `CloudOutlined`, `SendOutlined`, `RefreshRounded`) above a list of records. Each record is a compact row: type chip (`MX`, `TXT`, `CNAME`), name, value, priority if any, and a copy icon (the existing `CopyRow` pattern, with `copyLabel`). Where the record goes (Cloudflare DNS, Cloudflare Email Routing, Brevo) is the step icon, not a sentence.
- Empty and error states: `LoadingState` while loading, `Alert` with Retry on failure, same as other pages.
- The list refreshes with `GET /domains` every 15 s while the tab is open (cheap: stored results, no DNS). DNS is only queried by `POST .../check`.

### 5.2 Add Domain dialog
- Title "Add Domain". One field `Subdomain` with an end adornment `.rsalehin24.me` (the suffix is the primary name from the API, not a constant). Live preview line "library.rsalehin24.me" below. Lower-case enforced as the owner types.
- Client validation (mirrors the server, which stays authoritative): 1 to 63 characters, `[a-z0-9-]`, no leading or trailing hyphen, not in `reserved_labels` from `GET /domains`, not already listed. Button `Add Domain` disabled until valid.
- Submit through `authorize()`: a `confirmed` operation, so the existing `ConfirmPassword` dialog appears when needed. On success: close, toast "Domain added", reload list, open the new row's "Records To Add" panel and run one check automatically.

### 5.3 Create Mailbox dialog
- `Username prefix` stays first (existing tests fill it by that label). Next to it a `Domain` select (MUI `TextField select`, `label="Domain"`): primary first, then others alphabetically, preselected to the primary; helper text shows the full address (`ui-fixture@rsalehin24.me`).
- A `pending` domain is listed with "(Pending)" and, when chosen, shows a warning `Alert` plus a checkbox `Create anyway`; the dialog sends `allow_pending_domain: true` only then. An `active` domain needs nothing.
- Existing button names `Create mailbox` and `New mailbox` are not renamed in this change (they are test contract and the theme already renders Title Case); renaming is a separate owner decision.

### 5.4 Elsewhere
- Mailboxes, Forwarding, Incoming, Outgoing, history: no layout change (they already show the full address). Protected-mailbox form: validate against `domains` instead of the fixed regex.
- Optional later (not in this change): a domain filter chip on Mailboxes.

## 6. Subdomain management: files, calls, JSON, tests

### 6.1 Files
Add (each one purpose, short functions per `AGENTS.md`):
- `frontend/src/domains.ts`: types `MailDomain`, `DomainCheck`, `DomainRecord`, `DomainList`; pure helpers `validDomainLabel(label, reserved, existing)`, `fullDomain(label, primary)`, `domainChoices(list)`. Pure, so `test:reads` can import it.
- `frontend/src/useDomains.ts`: hook like `useForwarding.ts`: load, 15 s refresh, `check(name)`, `add(label)`, `remove(name)`; prefilled from `cached('/domains')`.
- `frontend/src/DomainSettings.tsx`: the tab (header, list, empty/error/loading).
- `frontend/src/DomainRow.tsx`: one domain card (name, chips, count, actions, expandable records).
- `frontend/src/DomainChecks.tsx`: the icon strip and its tooltips.
- `frontend/src/DomainRecords.tsx`: the three-step graphic and the copyable record rows.
- `frontend/src/AddDomainDialog.tsx` (built as `DomainDialogs.tsx` with the delete confirm, D-217).

Change:
- `frontend/src/SettingsView.tsx`: add `'domains'` to `names`, a third `<Tab value="domains" label="Domains" .../>`, render `<DomainSettings/>`. (File is already 104 lines; the new tab body lives in its own file.)
- `frontend/src/MailboxDialogs.tsx`: `PasswordDialog` create mode gets the `Domain` select, uses the chosen domain instead of the `domain` constant, sends `allow_pending_domain` when ticked.
- `frontend/src/api.ts`: delete `export const domain`; add the new error codes to `errorMessages` (6.6).
- `frontend/src/RecoverySettings.tsx:56`: validate with `domains` (suffix match against the list) and say "Enter a mailbox address on one of your domains."
- `frontend/src/App.tsx`: add `'/domains'` to the post-login prefetch list (`['/telemetry','/accounts','/diagnostics']`).
- `frontend/src/MailboxDialogs.tsx`: remove the unused exported `DeleteDialog` (dead code; the DELETE route it calls is not ported).
- `frontend/package.json`: `test:reads` also compiles `src/domains.ts`.
- `tools/check_reads.mjs`, `tools/check_browser.mjs`: new assertions (6.7). `tools/check_browser.mjs` line with `['Security', 'Outgoing mail provider']` becomes `['Security', 'Outgoing mail provider', 'Domains']` (update, not weaken; log in `DECISIONS.md`).

### 6.2 Calls
All under `/api`, same guards and error shape as 2.1. DNS is never queried by `GET`.

| Call | Guard | Purpose |
|---|---|---|
| `GET /domains` | A | list with last check results |
| `POST /domains` | C | add a subdomain, store as pending, refresh the in-memory domain set |
| `POST /domains/{name}/check` | A | run the DNS and local checks now, update stored result |
| `DELETE /domains/{name}` | C and R | remove; refused for primary or while mailboxes use it |
| `POST /accounts/create` | A | unchanged shape plus optional `allow_pending_domain` |

### 6.3 JSON
`GET /api/domains` reply:
```json
{
  "primary": "rsalehin24.me",
  "reserved_labels": ["mail", "delivery", "www"],
  "domains": [
    {
      "name": "rsalehin24.me",
      "primary": true,
      "state": "active",
      "created": 1764000000,
      "checked_at": 1764590000,
      "mailboxes": 1,
      "checks": {
        "mx": {"state": "ok"}, "spf": {"state": "ok"}, "dkim": {"state": "ok"},
        "dmarc": {"state": "ok"}, "routing": {"state": "ok"}, "server": {"state": "ok"}
      },
      "records": []
    },
    {
      "name": "library.rsalehin24.me",
      "primary": false,
      "state": "pending",
      "created": 1764580000,
      "checked_at": 1764590100,
      "mailboxes": 0,
      "checks": {
        "mx": {"state": "ok"},
        "spf": {"state": "fail", "reason": "missing_include"},
        "dkim": {"state": "fail", "reason": "record_missing"},
        "dmarc": {"state": "ok", "reason": "inherited"},
        "routing": {"state": "ok"},
        "server": {"state": "ok"}
      },
      "records": [
        {"check": "spf", "where": "cloudflare_dns", "type": "TXT", "name": "library.rsalehin24.me",
         "value": "v=spf1 include:_spf.mx.cloudflare.net include:spf.brevo.com ~all"},
        {"check": "dkim", "where": "brevo", "type": "CNAME", "name": "brevo1._domainkey.library.rsalehin24.me",
         "value": "b1.library-rsalehin24-me.dkim.brevo.com"}
      ]
    }
  ]
}
```
- `state`: `pending` or `active` (D-135). `active` means MX, SPF, DKIM and Server are `ok`; DMARC and Routing are shown but do not gate (Routing is informational when the Cloudflare token cannot read it; then `unknown`). Recomputed on every check; no `degraded` state in this change (open question 9.2).
- Check `state`: `ok`, `fail`, `unknown` (not run yet or lookup failed). `reason` is a short machine code the UI turns into a tooltip (`missing_include`, `record_missing`, `inherited`, `lookup_failed`, ...); unknown reasons render as plain text via the `errorMessage` fallback.
- `records`: only for failing checks; `where` is `cloudflare_dns`, `cloudflare_routing` or `brevo`; `priority` (integer) is present for `MX`. Values come from the server (Brevo DKIM values are read from Brevo only if a Brevo API key exists; otherwise a record is absent and the UI shows the "Brevo" step icon with a tooltip "Copy the DKIM records from Brevo"). Open point 9.3.
- `mailboxes`: accounts on the domain plus retained deleted mailboxes (they block removal too).

`POST /api/domains` request `{"name": "library.rsalehin24.me"}`; reply: the same domain object (200). The UI builds `name` as `${label}.${primary}`. Errors: 422 `invalid_domain`, 403 `reserved_domain`, 409 `domain_already_exists`, 503 `service_temporarily_unavailable` (the row stays `pending` and can be re-checked).

`POST /api/domains/{name}/check` request `{}`; reply: the domain object. Errors: 404 `domain_not_found`, 429 `rate_limited` (server keeps at least 5 s between checks per domain), 503 `service_temporarily_unavailable`.

`DELETE /api/domains/{name}` request `{}` (a body is required by `api()`); reply `{"removed": true}`. Errors: 404 `domain_not_found`, 403 `domain_primary`, 409 `domain_in_use`, and the usual `password_confirmation_required` / `recent_authentication_required` (the UI opens the existing dialogs through `authorize()`).

`POST /api/accounts/create` adds optional `allow_pending_domain: boolean` (default false). Error 409 `domain_not_active` when the domain is pending and the flag is absent; 422 `invalid_address` for an unknown domain (existing code).

### 6.4 UI call flow
1. App login: prefetch `/domains`. `PasswordDialog` and Domains tab read the cache first.
2. Add: `authorize(() => api('/domains', {name}))`, then `api('/domains/${name}/check', {})`, then reload. `api()` clears the cache after each body call, so the following `GET /domains` is fresh.
3. Check Again: `api('/domains/${name}/check', {})`, replace the row with the reply.
4. Delete: `authorize(() => api('/domains/${name}', {}, 'DELETE'))` after a confirm dialog that requires typing the domain name (same pattern as the mailbox delete, no checkbox).

### 6.5 Accessibility and layout rules
- Every icon button has `aria-label` and a tooltip; the check items are not buttons (tabIndex 0 so tooltips open on keyboard focus, like the existing `StatusBadge` wrapper).
- No horizontal overflow at 360 px (test at 360, 768, 1280, light and dark).
- Touch targets 48 px on phones (theme already enforces on buttons and icon buttons).

### 6.6 New error messages (`errorMessages` in `api.ts`)
`invalid_domain` "Enter a valid subdomain name."; `reserved_domain` "This name is reserved."; `domain_already_exists` "This domain is already added."; `domain_not_found` "This domain could not be found."; `domain_primary` "The primary domain cannot be removed."; `domain_in_use` "Delete the mailboxes on this domain first."; `domain_not_active` "This domain is not ready yet. Finish its DNS records or create anyway."

### 6.7 Tests to add
`tools/check_reads.mjs` (via `test:reads`):
- `validDomainLabel`: accepts `library`, `a-1`; rejects empty, 64 characters, uppercase, `-x`, `x-`, `a.b`, `mail`, `delivery`, `www`, an existing label.
- `fullDomain`, `domainChoices` ordering (primary first, then alphabetical, pending marked).
- `errorMessage` for each code in 6.6.
- A DELETE with a body goes out as DELETE with JSON (guards the `api()` "no body means GET" quirk).

`tools/check_browser.mjs`, new `domainsFlows(connection, fixture)` run after `relayFlows` and before `recoveryControls`:
1. Settings shows tabs `['Security','Outgoing mail provider','Domains']`; `?tab=domains` deep link and reload keep the tab.
2. Domains tab: one row `rsalehin24.me` with `Primary`, `Active`, five check items all "ok", no Delete button, count 9 (8 seeded plus the mailbox created earlier in the run; assert from the list rather than a literal if the order changes).
3. Add Domain: button disabled for `mail`, `Mail`, `a.b`, empty; add `library`; `ConfirmPassword` appears (wrong password shows "Invalid master password."; right password completes); row appears `Pending`; SPF and DKIM show "fail" via accessible names; hover tooltip text read through CDP `Input.dispatchMouseEvent` mouseMoved then `[role=tooltip]`; Records To Add panel shows two records; Copy button changes to "Copied".
4. Check Again with `build/fixture-dns.json` flipped to pass: chip becomes `Active`, five "ok", panel closes.
5. New Mailbox dialog lists `rsalehin24.me` and `library.rsalehin24.me`, primary preselected; creating `no-reply` on `library` shows `no-reply@library.rsalehin24.me` in the list and in its details page URL (`/mailboxes/no-reply%40library.rsalehin24.me/details`); pending domain path: add `cloud` with failing DNS, the dialog shows the warning and the `Create anyway` checkbox, create is blocked without it.
6. Delete Domain disabled with tooltip while a mailbox exists; after deleting that mailbox through the Deleted flow the domain deletes; the dialog requires typing the name, then `Reauthenticate` (second recovery code from `fixture.recovery_codes`) and the row disappears.
7. Intercepted `GET /api/domains` (`Fetch.fulfillRequest`, like the 120-account test) with an `unknown` check and a 503 `work_overloaded` first reply: grey help icon renders, one retry occurs, `Retry` alert on hard failure.
8. Layout: screenshots and `scrollWidth <= innerWidth` at 360, 768, 1280, light and dark, with the records panel open; dark contrast of the new icons not below 3:1.
9. `STORED_DATA` still 0 after the scenario.

Backend contract tests (owned by the backend plan, listed so the two stay aligned): golden JSON for the four domain calls above, guard matrix (`GET` authenticated only, `POST /domains` confirmed, `DELETE` confirmed and recent), `domain_in_use` with a retained deleted mailbox, `allow_pending_domain` behaviour, no DNS on `GET`.

### 6.8 Fixture DNS for the Chrome run
The fixture resolver answers from `build/fixture-dns.json`, a map of name to record sets, re-read on every check. Default file: primary all-ok; `library.rsalehin24.me` has MX and DMARC only. The script writes the SPF and DKIM records to flip the row to Active. No network, no extra HTTP endpoint.

### 6.9 Effort (frontend side, one developer, includes self-review and lint/typecheck)
| Item | Time |
|---|---|
| `domains.ts`, `useDomains.ts`, error messages, prefetch | 1 h 15 min |
| `DomainSettings`, `DomainRow`, `DomainChecks`, `DomainRecords` | 4 h 30 min |
| `AddDomainDialog` + delete confirm | 1 h 30 min |
| Create Mailbox select and pending override | 1 h 15 min |
| `RecoverySettings` regex, dead `DeleteDialog` removal, `SettingsView` tab | 0 h 45 min |
| `check_reads.mjs` additions | 0 h 45 min |
| `check_browser.mjs` scenario and existing-line updates | 3 h 30 min |
| **Total** | **13 h 30 min** |

## 7. Serving the built UI from the single Rust binary

### 7.1 Embedding versus directory
Options:
1. Embed the built `dist/` in the binary (compile-time, `include_bytes!`-based or a crate such as `rust-embed`). One file to deploy, no path to misconfigure, assets always match the binary and the evidence hash, works in a `scratch`/distroless image with no writable disk.
2. Serve a directory (`/app/static`) like today. Simple, allows hot-swapping the UI without rebuilding the binary, but adds a second artifact that can drift and a path that must be read-only and checked.

Recommendation: embed for release, with an optional directory override read only when `MAIL_ADMIN_STATIC_DIR` is set (development and the fixture). The embedding crate is a dependency decision for `05-DEPENDENCIES.md`; with no new crate the binary can embed with `include_bytes!` from a small build-script-free asset list (manual, error-prone). Needs owner approval either way.

Build order: npm builds `dist/` with the committed lockfile on the workstation, then the static release build embeds it (no image on the server, D-144). `frontend/dist` stays git-ignored. The binary exposes `--print-assets` (name, size, SHA-256) so evidence tooling replaces `build/frontend-export.json` and `export_frontend.py`.

### 7.2 Routing order
1. `/api/**`: API router; unknown paths return JSON 404 `api_not_found` with `no-store`, never HTML.
2. Exact embedded paths: `/assets/<hashed>`, `/favicon.svg`, `/icon.svg`, `/manifest.webmanifest`.
3. Any other `GET` (and `HEAD`): `index.html` (client routes: `/mailboxes`, `/mailboxes/<encoded email>/<tab>`, `/settings`, ...). A last path segment with a file extension that is not an embedded asset returns 404 `asset_not_found`, except under `/mailboxes/` (addresses contain dots). Methods other than GET/HEAD on non-API paths: 405.
4. Same request guard (Host, Origin, JSON content type, body limit) runs before routing for non-GET methods, as today.

### 7.3 Caching and headers
| Resource | `Cache-Control` | Validators | Notes |
|---|---|---|---|
| `/assets/index-<hash>.js`, `.css` | `public, max-age=31536000, immutable` | strong `ETag` = content hash | Vite names change with content; today the Python server sends no `Cache-Control` for these |
| `index.html` | `no-cache` | `ETag` of the content, `304` on `If-None-Match` | always revalidated, so a new binary is picked up on reload |
| `favicon.svg`, `icon.svg`, `manifest.webmanifest` | `public, max-age=3600` | `ETag` | unhashed, as today |
| `/api/**` | `no-store` | none | as today |

- Content types: `text/html; charset=utf-8`, `text/javascript`, `text/css`, `image/svg+xml`, `application/manifest+json`.
- Compression: assets are small (215 KB gzip for the JS); precompress at image build with the system `gzip -9` (no Rust dependency) and serve the `.gz` variant when `Accept-Encoding` allows it, with `Vary: Accept-Encoding`; otherwise identity. Egress stays well under the 1 GB/month goal because immutable caching means one download per browser per release.
- Security headers on every response (HTML, assets and API): `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Request-Id`, `X-Frame-Options: DENY`, HSTS (per `07-SECURITY.md`), and the CSP below.

### 7.4 CSP
Keep today's policy: `default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'`.
- Scripts are already strict (no inline script, no `eval`, one external module); that satisfies the "no inline scripts" line of `07-SECURITY.md`.
- `style-src 'unsafe-inline'` stays unless Emotion is given a per-response nonce (needs a template step on `index.html` and an Emotion `CacheProvider` change in `main.tsx`). Not recommended now; revisit only after a spike proves the app runs without it and `make browser` asserts zero CSP violations (CDP `Log.entryAdded`).
- `img-src data:` is required by the TOTP QR (`data:image/svg+xml;base64`).
- Add a browser assertion: no `Content-Security-Policy` violation messages during the whole run (not tested today).

### 7.5 CSRF
**Decided (D-155): add a CSRF token**, on top of the exact `Origin` check, JSON-only content type and the `SameSite=Strict` `__Host-` cookie of today. The server issues a random per-session token and refuses a state change without it (`403 invalid_csrf_token`, compared in constant time; sign-in routes, which have no session yet, rely on the other checks). the frontend change is confined to `api.ts` `request()`: read the token from the `/2fa/verify` and `/session` replies (`{authenticated:true, csrf:"..."}`), keep it in memory, send `X-CSRF-Token` on every non-GET call, and clear it in `clearSessionData`. Cost 1 h 30 min including a `check_reads.mjs` case and one more `Fetch` assertion in the browser run, plus about 0 h 30 min on the server.

### 7.6 Effort (Rust-side work this file asks for)
| Item | Time |
|---|---|
| Asset embedding, routing, SPA fallback, headers, `304`, gzip variants, unit tests | 4 h 0 min |
| Frontend build to Rust build wiring, `--print-assets`, Makefile `browser` target change | 1 h 30 min |
| Fixture executable, seeded data, `ui-fixture.json`, fake DNS, readiness probe | 6 h 0 min |
| Port the HTTP boundary tests (cache, CSP, `api_not_found`, host/origin) | 1 h 30 min |
| **Total** | **13 h 0 min** |

## 8. Order of work
1. Backend domain API with golden JSON (backend plan), then Rust fixture with fake DNS.
2. Frontend files 6.1 against the fixture: lint, typecheck, `test:reads`, `make browser` (T1).
3. Rust static serving and header tests (T2); `make browser` against the embedded assets.
4. Deploy gates are T3 and belong to the backend and host plans.

## 9. Open decisions (to ask the owner)
1. Embedding crate versus manual `include_bytes!` versus directory (7.1). Recommended: a small embedding crate for release plus the directory override for development. Built as an own `build.rs` with `include_bytes!` (05 section 5.4), no override (D-220).
2. Domain state model: keep `pending`/`active` (recommended) or add `degraded` for an active domain whose DNS later fails (extra chip and tooltip, about 1 h more).
3. Brevo DKIM record values: shown only if a Brevo API key is stored (`api_key` already exists in relay settings), or the owner copies them from Brevo by hand (recommended, no new secret scope).
4. CSRF token (7.5): ANSWERED D-155, add the token.
5. Tab placement: Domains as the third Settings tab (recommended, minimal churn) or a top-level "Domains" navigation item.
6. Rename `New mailbox`/`Create mailbox` to Title Case literals now (touches the test lines that click them by name) or leave to the owner's redesign session (recommended).
7. Drop the three unused backend routes (2.3) and the dead `DeleteDialog` (recommended).
