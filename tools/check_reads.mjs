// Exercise the actual TypeScript request scheduler with controlled fetch latency.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
globalThis.window = new EventTarget();
const code = await readFile(new URL('../build/read-tests/api.js', import.meta.url), 'utf8');
const { api, cached, clearSessionData, ApiError, errorMessage } = await import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);
const requests = [];
globalThis.fetch = (url, options) => new Promise((resolve, reject) => {
  const item = { url, finish: () => resolve({ ok: true, json: async () => ({ url, observed_at: 123 }) }) };
  requests.push(item);
  options.signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')), { once: true });
});
const tick = () => new Promise(resolve => setTimeout(resolve, 0));
const slow = api('/diagnostics');
const duplicate = api('/diagnostics');
const accounts = api('/accounts');
const provider = api('/settings/relay');
const queued = api('/other');
const telemetry = api('/telemetry');
await tick();
assert.equal(requests.length, 3, 'Two primary reads and reserved telemetry slot');
requests.find(item => item.url === '/api/accounts').finish();
await accounts; await tick();
assert.equal(requests.length, 4);
assert.deepEqual(cached('/accounts'), { url: '/api/accounts', observed_at: 123 });
requests.find(item => item.url === '/api/telemetry').finish();
await telemetry;
assert.equal(requests.filter(item => item.url === '/api/diagnostics').length, 1);
requests.find(item => item.url === '/api/diagnostics').finish();
assert.deepEqual(await slow, await duplicate);
const remaining = Promise.allSettled([provider, queued]);
clearSessionData();
assert.equal(cached('/accounts'), undefined);
assert.ok((await remaining).every(item => item.status === 'rejected'));
console.log('PASS: bounded reads, duplicate sharing, independent telemetry, original timestamps, session cancellation');

const diagnosticId = 'd4970d8d-d0f9-4288-905e-89ff4ae646bb';
const displayError = new ApiError('invalid_master_password', 401, diagnosticId);
assert.equal(displayError.message, 'Invalid master password.');
assert.equal(displayError.requestId, diagnosticId, 'Diagnostic IDs remain available internally');
assert.equal(errorMessage('backup_integrity_failed'), 'Backup integrity failed.');
globalThis.fetch = async () => ({ok: false, status: 401, json: async () => ({error: 'authentication_failed', request_id: diagnosticId})});
await assert.rejects(api('/security/reauth', {password: 'wrong'}), error => error.code === 'authentication_failed' && error.message === 'Invalid master password.' && error.requestId === diagnosticId);
await assert.rejects(api('/security/reauth/verify', {code: 'wrong'}), error => error.message === 'Invalid verification code.');
const formatCode = await readFile(new URL('../build/read-tests/format.js', import.meta.url), 'utf8');
const { formatDate, formatTime, formatClock, formatDateTime, formatAge } = await import(`data:text/javascript;base64,${Buffer.from(formatCode).toString('base64')}`);
const now = new Date('2026-11-24T14:30:00Z');
assert.equal(formatDate('2026-08-10T03:00:00Z', now), '10 Aug 2026');
assert.equal(formatDate('2026-08-09T18:00:00Z', now), '10 Aug 2026', 'Dates use the Dhaka calendar');
assert.equal(formatDate('2026-11-24T13:00:00Z', now), 'Today');
assert.equal(formatDate('2026-11-23T10:00:00Z', now), 'Yesterday');
assert.equal(formatTime('2026-11-24T14:18:00Z'), '8:18 PM', 'Times are 12-hour Dhaka time without a leading zero');
assert.equal(formatClock('2026-11-24T14:07:05Z'), '8:07:05 PM');
assert.equal(formatDateTime('2026-11-24T14:18:00Z', now), 'Today, 8:18 PM');
assert.equal(formatDateTime('2026-08-10T03:00:00Z', now), '10 Aug 2026, 9:00 AM');
assert.deepEqual(['2026-11-24T14:29:58Z', '2026-11-24T14:29:30Z', '2026-11-24T14:25:00Z', '2026-11-24T12:22:00Z', '2026-11-24T12:30:00Z'].map(value => formatAge(value, now)),
  ['just now', '30 s ago', '5 min ago', '2 h 8 min ago', '2 h ago']);
assert.equal(formatAge('2026-11-20T14:18:00Z', now), '20 Nov 2026, 8:18 PM', 'Ages older than a day show the date');
console.log('PASS: friendly errors without visible diagnostic IDs, authentication context, consistent dates');

// CSRF token (D-155): taken from `/session`, sent only on state changes, kept across re-authentication, gone with the session.
const sent = [];
globalThis.fetch = async (url, options) => {
  sent.push({ url, method: options.method, token: options.headers['X-CSRF-Token'], type: options.headers['Content-Type'], body: options.body });
  return { ok: true, status: 200, json: async () => (url === '/api/session' ? { authenticated: true, csrf: 'token-1' } : {}) };
};
await api('/session');
await api('/domains/library.rsalehin24.me', {}, 'DELETE');
assert.deepEqual(sent.at(-1), { url: '/api/domains/library.rsalehin24.me', method: 'DELETE', token: 'token-1', type: 'application/json', body: '{}' }, 'A DELETE with a body goes out as DELETE with JSON and the token');
await api('/security/reauth', { password: 'x' });
await api('/domains', { name: 'library.rsalehin24.me' });
assert.equal(sent.at(-1).token, 'token-1', 'Re-authentication keeps the session token');
await api('/accounts');
assert.equal(sent.at(-1).token, undefined, 'Reads carry no token');
clearSessionData();
await api('/domains', { name: 'cloud.rsalehin24.me' });
assert.equal(sent.at(-1).token, undefined, 'A cleared session sends no token');
await api('/session');
await api('/logout', {});
assert.equal(sent.at(-1).token, 'token-1', 'Sign-out still proves the session');
await api('/domains', { name: 'cloud.rsalehin24.me' });
assert.equal(sent.at(-1).token, undefined, 'Signing out forgets the token');
for (const [code, text] of [['invalid_domain', 'Enter a valid subdomain name.'], ['reserved_domain', 'This name is reserved.'],
  ['domain_already_exists', 'This domain is already added.'], ['domain_not_found', 'This domain could not be found.'],
  ['domain_primary', 'The primary domain cannot be removed.'], ['domain_in_use', 'Delete the mailboxes on this domain first.'],
  ['domain_not_active', 'This domain is not ready yet. Finish its DNS records or create anyway.']]) assert.equal(errorMessage(code), text);
// A token made stale by a sign-in in another tab is refreshed once from `/session`, then the call is sent again.
const replies = [{ ok: false, status: 403, json: async () => ({ error: 'invalid_csrf_token' }) },
  { ok: true, status: 200, json: async () => ({ authenticated: true, csrf: 'token-2' }) },
  { ok: true, status: 200, json: async () => ({ removed: true }) }];
sent.length = 0;
globalThis.fetch = async (url, options) => { sent.push({ url, method: options.method, token: options.headers['X-CSRF-Token'] }); return replies.shift(); };
assert.deepEqual(await api('/domains/cloud.rsalehin24.me', {}, 'DELETE'), { removed: true });
assert.deepEqual(sent.map(item => [item.url, item.method, item.token]), [
  ['/api/domains/cloud.rsalehin24.me', 'DELETE', undefined], ['/api/session', 'GET', undefined], ['/api/domains/cloud.rsalehin24.me', 'DELETE', 'token-2']]);
globalThis.fetch = async () => ({ ok: false, status: 403, json: async () => ({ error: 'invalid_csrf_token' }) });
await assert.rejects(api('/domains', { name: 'x.rsalehin24.me' }), error => error.code === 'invalid_csrf_token', 'Refreshed only once');
console.log('PASS: CSRF token lifecycle and refresh, DELETE with a body, domain error messages');

const domainsCode = await readFile(new URL('../build/read-tests/domains.js', import.meta.url), 'utf8');
const { validDomainLabel, fullDomain, domainChoices, existingLabels, onListedDomain } = await import(`data:text/javascript;base64,${Buffer.from(domainsCode).toString('base64')}`);
const reserved = ['mail', 'delivery', 'www'];
for (const label of ['library', 'a-1', 'a', 'x'.repeat(63)]) assert.equal(validDomainLabel(label, reserved, ['cloud']), true, label);
for (const label of ['', 'x'.repeat(64), 'Library', '-x', 'x-', 'a.b', 'a_b', 'mail', 'delivery', 'www', 'cloud']) assert.equal(validDomainLabel(label, reserved, ['cloud']), false, label);
assert.equal(fullDomain('library', 'rsalehin24.me'), 'library.rsalehin24.me');
const listing = { primary: 'rsalehin24.me', reserved_labels: reserved, domains: [
  { name: 'zoo.rsalehin24.me', primary: false, state: 'active' }, { name: 'library.rsalehin24.me', primary: false, state: 'pending' },
  { name: 'rsalehin24.me', primary: true, state: 'pending' }] };
assert.deepEqual(domainChoices(listing), [
  { name: 'rsalehin24.me', pending: false, label: 'rsalehin24.me' },
  { name: 'library.rsalehin24.me', pending: true, label: 'library.rsalehin24.me (Pending)' },
  { name: 'zoo.rsalehin24.me', pending: false, label: 'zoo.rsalehin24.me' }], 'Primary first and never pending, then alphabetical');
assert.deepEqual(existingLabels(listing), ['zoo', 'library']);
assert.equal(onListedDomain('no-reply@library.rsalehin24.me', listing), true);
for (const address of ['no-reply@other.example', 'no-reply@rsalehin24.me.evil', '@rsalehin24.me', '-x@rsalehin24.me', 'A@rsalehin24.me', 'rsalehin24.me'])
  assert.equal(onListedDomain(address, listing), false, address);
console.log('PASS: subdomain labels, full names, Domain select order, protected-mailbox domains');
