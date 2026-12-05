// Standalone local Chrome fallback: synthetic fixture only, no additional packages.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { createServer } from 'node:net';
import { createHmac } from 'node:crypto';
import { get as httpsGet } from 'node:https';
import { setTimeout as delay } from 'node:timers/promises';

import { connect } from './browser_connection.mjs';
import { webmailFlows } from './check_webmail.mjs';

// The Rust UI fixture (rust/crates/web/examples/ui_fixture.rs): HTTPS with a throwaway certificate it reports.
const BASE = 'https://localhost:8765';
const FIXTURE = resolve('rust/target/debug/examples/ui_fixture');

// A GET that trusts exactly the fixture's certificate.
function fixtureGet(path, certificate) {
  return new Promise((done, fail) => {
    httpsGet(`${BASE}${path}`, { ca: certificate }, response => {
      let body = '';
      response.setEncoding('utf8');
      response.on('data', chunk => { body += chunk; });
      response.on('end', () => done({ status: response.statusCode, headers: response.headers, body }));
    }).on('error', fail);
  });
}

// The TOTP code (RFC 6238, SHA-1, 6 digits, 30 s) from the base32 secret setup showed, after
// waiting out the step whose code setup already used (the server refuses a replay).
async function freshTotpCode(secret, usedStep) {
  while (Math.floor(Date.now() / 30000) <= usedStep) await delay(250);
  return totpCode(secret);
}

function totpCode(secret) {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
  let bits = '';
  for (const character of secret) bits += alphabet.indexOf(character).toString(2).padStart(5, '0');
  const key = Buffer.from(bits.match(/.{8}/g).map(byte => parseInt(byte, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30000)));
  const digest = createHmac('sha1', key).update(counter).digest();
  const offset = digest[digest.length - 1] & 15;
  return String((digest.readUInt32BE(offset) & 0x7fffffff) % 1000000).padStart(6, '0');
}

// Only the theme preference (MUI's mui-* keys) may be stored in the browser; nothing else.
// Whether some element is described (tooltip detail, reachable without hovering) by text containing `text`.
const DESCRIBED = text => `[...document.querySelectorAll('[aria-describedby]')].some(element => element.getAttribute('aria-describedby').split(' ').some(id => document.getElementById(id)?.textContent.includes(${JSON.stringify(text)})))`;

// Only display choices (theme, icon-only navigation) may be stored in the browser.
const STORED_DATA = "Object.keys(localStorage).filter(key => !['theme', 'navigation'].includes(key)).length + sessionStorage.length";

async function openMailboxes(connection) {
  await connection.click({ tag: 'button', name: 'Mailboxes' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Mailboxes'`);
}

async function chooseTheme(connection, name) {
  await connection.click({ tag: 'button', name });
  await connection.until(`document.querySelector('.theme-toggle [aria-pressed=true]')?.textContent === ${JSON.stringify(name)}`);
}

async function responsive(connection) {
  for (const width of [360, 768, 1280]) {
    await connection.call('Emulation.setDeviceMetricsOverride', { width, height: 900, deviceScaleFactor: 1, mobile: false });
    await connection.until(`document.querySelector('h1')?.textContent === 'Mailboxes'`);
    const layout = await connection.read(`({width: innerWidth, document: document.documentElement.scrollWidth, table: getComputedStyle(document.querySelector('.desktop-table')).display, cards: getComputedStyle(document.querySelector('.mailbox-cards')).display})`);
    assert.ok(layout.document <= width, `No horizontal overflow at ${width}: ${JSON.stringify(layout)}`);
    assert.equal(width >= 960 ? layout.cards : layout.table, 'none');
    await connection.screenshot(`mailboxes-${width}`);
  }
}

async function recoveryControls(connection) {
  await openMailboxes(connection);
  await connection.until(`document.querySelector('a[href="/mailboxes/cloud%40rsalehin24.me/details"]') !== null`);
  await connection.click({ tag: 'a', name: 'cloud@rsalehin24.me' });
  await connection.until(`document.querySelector('[role=tab]')?.textContent === 'Details'`);
  await connection.click({ tag: 'button', name: 'Configuration' });
  await connection.until(`document.querySelector('h1')?.textContent === 'cloud@rsalehin24.me'`);
  await connection.click({ tag: 'button', name: 'Delete mailbox' });
  await connection.until(`document.querySelector('[role=dialog] select') !== null`);
  assert.equal(await connection.selected(), 'Retain for 7 days');
  assert.deepEqual(await connection.options(), ['Retain for 7 days', 'Retain for 30 days', 'Keep forever', 'Don’t Retain']);
  await connection.choose('Keep forever');
  assert.equal(await connection.read(`[...document.querySelectorAll('[role=dialog] button')].find(button => button.textContent === 'Delete mailbox').disabled`), true);
  await connection.fill('Type the mailbox address to confirm', 'wrong@rsalehin24.me');
  assert.equal(await connection.read(`[...document.querySelectorAll('[role=dialog] button')].find(button => button.textContent === 'Delete mailbox').disabled`), true);
  await connection.screenshot('recovery-delete-dialog');
  await connection.click({ tag: 'button', name: 'Cancel' });
  await connection.until(`document.querySelector('[role=dialog]') === null`);
  await connection.click({ tag: 'button', name: 'Deleted' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Deleted mailboxes' && document.body.textContent.includes('No deleted mailboxes.')`);
  await connection.call('Page.reload');
  await connection.until(`document.querySelector('h1')?.textContent === 'Deleted mailboxes'`);
  await connection.click({ tag: 'button', name: 'Protected' });
  await connection.until(`document.querySelector('input')?.closest('section')?.textContent.includes('Protected Mailboxes')`);
  assert.equal(await connection.read(`document.querySelector('title').textContent`), 'RSalehin24 Mail');
}

async function settingsTabs(connection) {
  await connection.click({ tag: 'button', name: 'Settings' });
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('[role=tab]')].map(tab => tab.textContent)`), ['Security', 'Outgoing mail provider', 'Cloudflare DNS']);
  await connection.call('Page.navigate', { url: `${BASE}/settings?tab=protected` });
  await connection.until(`location.pathname === '/deleted'`);
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('[role=tab]')].map(tab => tab.textContent)`), ['Deleted', 'Protected', 'Configure']);
  await connection.click({ tag: 'button', name: 'Protected' });
  await connection.until(`document.querySelector('input')?.closest('section')?.textContent.includes('Protected Mailboxes')`);
  assert.equal(await connection.read(`document.querySelectorAll('[aria-label="Go to page 2"]').length > 0`), true);
  assert.equal(await connection.read(`document.body.textContent.includes('Enable mailbox deletion')`), false);
  assert.equal(await connection.read(`Boolean([...document.querySelectorAll('input')].find(input => input.labels?.[0]?.textContent === 'Mailbox to protect').compareDocumentPosition(document.querySelector('.desktop-table')) & Node.DOCUMENT_POSITION_FOLLOWING)`), true);
  await connection.read(`document.querySelector('.desktop-table tbody tr button').click()`);
  await connection.until(`document.activeElement?.labels?.[0]?.textContent === 'Protection reason'`);
  assert.equal(await connection.read(`[...document.querySelectorAll('input')].find(input => input.labels?.[0]?.textContent === 'Mailbox to protect').disabled`), true);
  await connection.fill('Protection reason', 'Updated protection reason');
  await connection.click({tag: 'button', name: 'Save reason'});
  await connection.until(`document.querySelector('.desktop-table tbody tr').textContent.includes('Updated protection reason')`);
  await connection.until(`document.body.textContent.includes('Protection reason saved.')`);
  assert.equal(await connection.read(`document.body.textContent.includes('Save protections')`), false);

  await connection.call('Page.reload');
  await connection.until(`document.querySelector('[role=tab][aria-selected=true]')?.textContent === 'Protected'`);
  await connection.until(`document.querySelector('.desktop-table tbody tr')?.textContent.includes('Updated protection reason')`);
  await connection.fill('Mailbox to protect', 'single-action@rsalehin24.me');
  await connection.fill('Protection reason', 'Single action protection');
  await connection.click({tag: 'button', name: 'Add protection'});
  await connection.until(`document.body.textContent.includes('Mailbox protection added.')`);
  await connection.call('Page.reload');
  await connection.until(`document.querySelector('h1')?.textContent === 'Deleted mailboxes' && document.querySelector('[aria-label="Go to page 2"]') !== null`);
  await connection.click({tag: 'button', name: 'Go to page 2'});
  await connection.until(`document.querySelector('.desktop-table tbody')?.textContent.includes('single-action@')`);
  await connection.read(`[...document.querySelectorAll('.desktop-table tbody tr')].find(row => row.textContent.includes('single-action@')).querySelector('[aria-label^="Remove protection"]').click()`);
  await connection.until(`document.querySelector('#remove-protection-title') !== null`);
  assert.equal(await connection.read(`[...document.querySelectorAll('[role=dialog] button')].find(button => button.textContent === 'Remove protection').disabled`), true);
  await connection.click({tag: 'button', name: 'Cancel'});
  assert.equal(await connection.read(`document.querySelector('.desktop-table tbody').textContent.includes('single-action@')`), true);
  await connection.read(`[...document.querySelectorAll('.desktop-table tbody tr')].find(row => row.textContent.includes('single-action@')).querySelector('[aria-label^="Remove protection"]').click()`);
  await connection.click({tag: 'input', name: 'I understand the consequences of removing this protection.'});
  await connection.click({tag: 'button', name: 'Remove protection'});
  await connection.until(`document.querySelector('[role=dialog]') === null && document.body.textContent.includes('Mailbox protection removed.')`);
  await connection.call('Page.reload');
  await connection.until(`document.querySelector('.desktop-table tbody')?.textContent.includes('Updated protection reason')`);

  await connection.until(`document.querySelector('[aria-label="Go to page 2"]') !== null`);
  await connection.click({ tag: 'button', name: 'Go to page 2' });
  await connection.until(`document.body.textContent.includes('protected13@rsalehin24.me')`);
  await connection.click({ tag: 'button', name: 'Go to first page' });
  for (const dark of [false, true]) {
    if (dark) await chooseTheme(connection, 'Dark');
    for (const width of [360, 768, 1280]) {
      await connection.call('Emulation.setDeviceMetricsOverride', { width, height: 1000, deviceScaleFactor: 1, mobile: false });
      await connection.screenshot(`protected-mailboxes-${dark ? 'dark' : 'light'}-${width}`);
      assert.equal(await connection.read('document.documentElement.scrollWidth <= innerWidth'), true);
    }
  }
  await chooseTheme(connection, 'Light');
  await connection.call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 1000, deviceScaleFactor: 1, mobile: false });
  await connection.click({ tag: 'button', name: 'Configure' });
  await connection.until(`document.body.textContent.includes('Enable mailbox deletion')`);
  assert.equal(await connection.read(`document.querySelector('input[aria-label^="Remove protection"]') !== null || document.body.textContent.includes('Mailbox to protect')`), false);
  await connection.click({ tag: 'button', name: 'Backups' });
  await connection.until(`location.pathname === '/backups' && document.querySelector('[role=tab][aria-selected=true][id=backup-section-overview]') !== null`);
  assert.equal(await connection.read(`['Daily at 3:00 AM', 'Asia/Dhaka', '7 days'].every(text => document.body.textContent.includes(text))`), true);
  assert.equal(await connection.read(`document.body.textContent.includes('mail-admin-backup.service') || document.body.textContent.includes('host.restore_backup')`), false);
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('section h2')].map(heading => heading.textContent).filter(text => ['Back up now', 'Restore a backup'].includes(text))`), ['Restore a backup'], 'Backups run inside the server; only the restore command is shown');
  await connection.click({ tag: 'button', name: 'Show Restore a backup' });
  await connection.until(`document.body.textContent.includes('mailadmin restore-backup --config /etc/mailadmin/config.toml') && document.body.textContent.includes('<snapshot-id>')`);
  await connection.click({ tag: 'button', name: 'Copy command: Restore into an empty folder' });
  await connection.click({ tag: 'button', name: 'Hide Restore a backup' });
  await connection.until(`!document.body.textContent.includes('mailadmin restore-backup')`);
  assert.equal(await connection.read(`document.querySelector('.mailbox-table') === null`), true, 'The snapshot table lives on its own tab');
  await connection.click({ tag: 'button', name: 'Show Restore a backup' });
  await connection.click({ tag: 'button', name: 'Backups tab' });
  await connection.until(`document.querySelector('[role=tab][aria-selected=true][id=backup-section-backups]') !== null && document.querySelector('.page-gap') !== null`);
  assert.equal(await connection.read(`document.querySelector('.table-pagination select') !== null`), true);
  await connection.click({ tag: 'button', name: 'Logs' });
  await connection.until(`document.body.textContent.includes('Failed') && ${DESCRIBED('Synthetic transfer failure')}`);
  assert.equal(await connection.read(`[...document.querySelectorAll('button')].some(button => /Back up now|Refresh backups|Restore mail data|Retry backup|Reconcile/.test(button.textContent))`), false);
  for (const dark of [false, true]) {
    if (dark) await chooseTheme(connection, 'Dark');
    for (const width of [360, 768, 1280]) {
      await connection.call('Emulation.setDeviceMetricsOverride', { width, height: 1000, deviceScaleFactor: 1, mobile: false });
      await connection.screenshot(`backup-settings-${dark ? 'dark' : 'light'}-${width}`);
      assert.equal(await connection.read('document.documentElement.scrollWidth <= innerWidth'), true);
    }
  }
  await chooseTheme(connection, 'Light');
  await connection.call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 1000, deviceScaleFactor: 1, mobile: false });
  await connection.call('Page.reload');
  await connection.until(`document.querySelector('[role=tab][aria-selected=true]')?.textContent === 'Logs'`);
  await connection.call('Fetch.enable', {patterns: [{urlPattern: '*/api/backups?kind=operations*', requestStage: 'Request'}]});
  connection.events.set('Fetch.requestPaused', event => { void connection.call('Fetch.fulfillRequest', {requestId: event.requestId, responseCode: 200, responseHeaders: [{name: 'Content-Type', value: 'application/json'}], body: Buffer.from(JSON.stringify({items: [{id: 'complete-operation', kind: 'backup', snapshot: '', state: 'complete', phase: 'complete', created: 1700000000, updated: 1700000100, error: '', result: {}}], total: 1, page: 1, page_size: 10, busy: false, observation: null})).toString('base64')}); });
  await connection.call('Page.reload');
  await connection.until(`document.querySelector('.desktop-table tbody')?.textContent.includes('Complete')`);
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.desktop-table th')].map(cell => cell.textContent)`), ['Date', 'Time', 'Operation', 'Status', 'Last update']);
  await connection.call('Fetch.disable');
  connection.events.delete('Fetch.requestPaused');

}

async function mailboxFlows(connection, fixture) {
  await connection.click({ tag: 'button', name: 'New mailbox' });
  await connection.until(`document.querySelector('[role=dialog]') !== null`);
  await connection.fill('Username prefix', 'ui-fixture');
  await connection.fill('Display name', 'Browser fixture');
  await connection.fill('Notes / purpose', '<img src=x onerror=window.__mailFixtureInjected=true>');
  await connection.fill('Mailbox password', '  synthetic mailbox password 42  ');
  await connection.click({ tag: 'button', name: 'Create mailbox' });
  await connection.until(`document.querySelector('[role=dialog]') === null && document.querySelectorAll('.desktop-table tbody tr').length === 9`);
  await connection.fill('Search mailboxes', 'ui-fixture');
  await connection.until(`document.querySelectorAll('.desktop-table tbody tr').length === 1`);
  assert.equal(await connection.read(`document.querySelector('.desktop-table tbody').textContent.includes('<img src=x')`), true);
  assert.equal(await connection.read(`Boolean(window.__mailFixtureInjected) || Boolean(document.querySelector('img[src=x]'))`), false);
  await connection.click({ tag: 'button', name: 'Actions for ui-fixture@rsalehin24.me' });
  await connection.click({ tag: 'button', name: 'Mailbox settings' });
  await connection.until(`document.body.textContent.includes('Incoming · IMAP')`);
  for (const name of ['Apple Mail', 'Gmail', 'Thunderbird / Outlook', 'Nextcloud', 'Raw details']) {
    await connection.click({ tag: 'button', name });
    assert.equal(await connection.read(`[...document.querySelectorAll('[role=tab][aria-selected=true]')].at(-1).textContent`), name);
  }
  await connection.click({ tag: 'button', name: 'Show Good to know' });
  assert.equal(await connection.read(`document.body.textContent.includes('Stored passwords cannot be shown again')`), true);
  assert.equal(await connection.read('location.pathname'), '/mailboxes/ui-fixture%40rsalehin24.me/connections');
  await connection.until(`document.body.textContent.includes('the server does not copy them itself')`);
  const clientInstructions = await connection.read(`document.body.textContent`);
  assert.ok(clientInstructions.includes('IMAP Sent folder'));
  assert.ok(clientInstructions.includes('587') && clientInstructions.includes('STARTTLS'));
  assert.ok(!clientInstructions.includes('smtp-relay.brevo.com'));
  assert.ok(!clientInstructions.includes('Reveal outgoing key'));
  assert.ok(!clientInstructions.includes('Copy outgoing key'));
  await connection.click({ tag: 'button', name: 'Configuration' });
  await connection.until(`document.body.textContent.includes('Change password')`);
  await connection.click({ tag: 'button', name: 'Change password' });
  await connection.fill('Mailbox password', '  replacement fixture password 42  ');
  await connection.click({ tag: 'button', name: 'Reset password' });
  await connection.until(`document.querySelector('#confirm-title') !== null`);
  await connection.fill('Master password', 'incorrect password');
  await connection.click({ tag: 'button', name: 'Confirm' });
  await connection.until(`[...document.querySelectorAll('[role=alert]')].some(element => element.textContent.includes('Invalid master password.'))`);
  assert.equal(await connection.read(`document.querySelector('#confirm-title').closest('[role=dialog]').querySelector('[role=alert]').textContent`), 'Invalid master password.');
  assert.equal(await connection.read(`document.querySelector('#confirm-title') !== null`), true);
  await connection.fill('Master password', fixture.password);
  await connection.click({ tag: 'button', name: 'Confirm' });
  await connection.until(`document.querySelector('[role=dialog]') === null`);
  assert.equal(await connection.read(STORED_DATA), 0);
  await connection.fill('Display name', 'Updated mailbox');
  await connection.click({ tag: 'button', name: 'Save details' });
  await connection.until(`document.querySelector('.page-subtitle')?.textContent === 'Updated mailbox'`);
  await connection.call('Page.reload');
  await connection.until(`document.querySelector('h1')?.textContent === 'ui-fixture@rsalehin24.me'`);
  await connection.until(`document.querySelector('input[value="Updated mailbox"]') !== null`);
  await connection.click({ tag: 'button', name: 'Details' });
  await connection.until(`location.pathname.endsWith('/details')`);
  await connection.read('history.back()');
  await connection.until(`location.pathname.endsWith('/configuration')`);

  await connection.read('history.forward()');
  await connection.until(`location.pathname.endsWith('/details')`);
  await openMailboxes(connection);
  await connection.until(`document.body.textContent.includes('Updated mailbox')`);
  assert.equal(await connection.read(`getComputedStyle(document.querySelector('thead th:nth-child(3)')).textAlign`), 'center');
  assert.equal(await connection.read(`document.querySelector('.stat-row') === null`), true);
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.desktop-table th')].map(cell => cell.textContent.trim()).filter(Boolean)`), ['Mailbox', 'Creation Date', 'Inbox', 'Sending', 'Actions']);
  assert.equal(await connection.read(`Boolean(document.querySelector('.pagination [aria-label="Go to first page"]')) && Boolean(document.querySelector('[aria-label="Go to last page"]'))`), true);

  assert.match(await connection.read(`document.querySelector('.desktop-table tbody time').textContent`), /^(Today|Yesterday|\d{1,2} [A-Z][a-z]{2} \d{4})$/);

  const favicon = await fixtureGet('/favicon.svg', fixture.certificate);
  assert.equal(favicon.headers['content-type'].includes('image/svg+xml'), true);
  assert.equal(favicon.body.startsWith('<svg'), true);
  for (const dark of [false, true]) {
    if (dark) await chooseTheme(connection, 'Dark');
    for (const width of [360, 768, 1280]) {
      await connection.call('Emulation.setDeviceMetricsOverride', { width, height: 1000, deviceScaleFactor: 1, mobile: false });
      await connection.screenshot(`redesign-${dark ? 'dark' : 'light'}-${width}`);
      assert.equal(await connection.read('document.documentElement.scrollWidth <= innerWidth'), true);
    }
  }
  await chooseTheme(connection, 'Light');
}

async function relayFlows(connection, fixture) {
  await connection.click({ tag: 'button', name: 'Outgoing mail provider' });
  await connection.fill('Brevo SMTP login', 'synthetic-browser-login');
  await connection.fill('Brevo SMTP key', 'synthetic-browser-key');
  await connection.click({ tag: 'button', name: 'Save relay' });
  // Settings still need the password and a second factor (operations need only the password).
  await connection.until(`document.querySelector('#reauth-title') !== null`);
  await connection.fill('Master password', 'incorrect password');
  await connection.click({ tag: 'button', name: 'Verify password' });
  await connection.until(`[...document.querySelectorAll('[role=alert]')].some(element => element.textContent.includes('Invalid master password.'))`);
  await connection.fill('Master password', fixture.password);
  await connection.click({ tag: 'button', name: 'Verify password' });
  await connection.until(`[...document.querySelectorAll('button')].some(button => button.textContent === 'Recovery code')`);
  await connection.click({ tag: 'button', name: 'Recovery code' });
  await connection.fill('Recovery code', fixture.recovery_codes.at(-1));
  await connection.click({ tag: 'button', name: 'Verify second factor' });
  await connection.until(`[...document.querySelectorAll('dt')].some(term => term.textContent === 'Saved revision' && term.nextElementSibling?.textContent === '1')`);
  assert.equal(await connection.read(`document.querySelector('input[autocomplete="new-password"]').value`), '');
  await connection.click({ tag: 'button', name: 'Test connection' });
  await connection.until(`document.body.textContent.includes('Connection only') && ${DESCRIBED('No email was sent')}`);
  assert.equal(await connection.read(`document.body.textContent.includes('Administrator email delivery needs verification')`), true);
  await connection.click({ tag: 'button', name: 'Refresh provider credits' });
  await connection.until(`document.body.textContent.includes('No API key configured')`);
  assert.equal(await connection.read(STORED_DATA), 0);
}

async function verificationFlows(connection) {
  await openMailboxes(connection);
  await connection.until(`document.querySelector('input[aria-label="Select cloud@rsalehin24.me"]') !== null`);
  await connection.click({ tag: 'input', name: 'Select cloud@rsalehin24.me' });
  await connection.click({ tag: 'input', name: 'Select mail@rsalehin24.me' });
  await connection.click({ tag: 'button', name: 'Verify selected senders' });
  assert.equal(await connection.read(`[...document.querySelectorAll('.dialog-paper')].every(paper => paper.scrollWidth <= paper.clientWidth)`), true, 'A dialog never scrolls sideways');
  await connection.click({ tag: 'button', name: 'Send 2 test emails' });
  await connection.until(`document.querySelectorAll('[role=dialog] button').length > 0 && [...document.querySelectorAll('[role=dialog] button')].filter(button => button.textContent === 'I received this email' && button.offsetParent !== null).length === 2`);
  await connection.read(`[...document.querySelectorAll('[role=dialog] button')].find(button => button.textContent === 'I received this email' && button.offsetParent !== null).click()`);
  await connection.until(`[...document.querySelectorAll('[role=dialog] button')].filter(button => button.textContent === 'I received this email' && button.offsetParent !== null).length === 1`);
  await connection.click({ tag: 'button', name: 'Done' });
  await connection.until(`document.querySelector('[role=dialog]') === null`);
  await connection.click({ tag: 'button', name: 'Settings' });
  await connection.click({ tag: 'button', name: 'Outgoing mail provider' });
  await connection.until(`document.body.textContent.includes('Administrator email delivery needs verification')`);
  await connection.until(`[...document.querySelectorAll('section h2')].some(heading => heading.textContent === 'Delivery tests')`);
}

async function pressEscape(connection) {
  for (const type of ['keyDown', 'keyUp']) await connection.call('Input.dispatchKeyEvent', { type, key: 'Escape', code: 'Escape', windowsVirtualKeyCode: 27 });
}

// Keyboard focus survives overlays: a menu item that opens a dialog, and the phone navigation drawer.
async function focusFlows(connection) {
  await openMailboxes(connection);
  await connection.click({ tag: 'button', name: 'Actions for cloud@rsalehin24.me' });
  await connection.click({ tag: 'button', name: 'Change password' });
  await connection.until(`document.querySelector('[role=dialog]') !== null`);
  await pressEscape(connection);
  await connection.until(`document.querySelector('[role=dialog]') === null`);
  assert.equal(await connection.read(`document.activeElement.getAttribute('aria-label')`), 'Actions for cloud@rsalehin24.me');
  await connection.call('Emulation.setDeviceMetricsOverride', { width: 390, height: 900, deviceScaleFactor: 1, mobile: false });
  await connection.click({ tag: 'button', name: 'Open navigation' });
  await connection.until(`document.querySelector('[role=dialog][aria-label=Navigation]')?.contains(document.activeElement) === true`);
  await pressEscape(connection);
  await connection.until(`document.querySelector('[role=dialog]') === null && document.activeElement.getAttribute('aria-label') === 'Open navigation'`);
  await connection.call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 1000, deviceScaleFactor: 1, mobile: false });
}

async function securityAndServer(connection) {
  await connection.click({ tag: 'button', name: 'Settings' });
  await connection.click({ tag: 'button', name: 'Security' });
  const headings = await connection.read(`[...document.querySelectorAll('#security-heading ~ * h3')].map(element => element.textContent)`);
  assert.deepEqual(headings, ['Master password', 'Authenticator app', 'Recovery codes', 'Email verification codes']);
  await connection.read(`document.querySelector('#security-heading').scrollIntoView({block: 'start'})`);
  await connection.screenshot('security-cards');
  await connection.click({ tag: 'button', name: 'Change password' });
  await connection.until(`document.querySelector('#master-password-form') !== null`);
  await connection.fill('New password', 'synthetic new password for layout');
  await connection.fill('Confirm new password', 'different password');
  assert.equal(await connection.read(`[...document.querySelectorAll('[role=dialog] button')].find(button => button.textContent === 'Save new password').disabled`), true);
  await connection.click({ tag: 'button', name: 'Cancel' });
  await connection.until(`document.querySelector('[role=dialog]') === null`);
  assert.equal(await connection.read('document.activeElement.textContent'), 'Change password', 'Closing a dialog with an autofocused field returns focus to its opener');
  await connection.call('Network.enable');
  const active = new Set(), times = []; let maximum = 0;
  connection.events.set('Network.requestWillBeSent', event => {
    if (new URL(event.request.url).pathname === '/api/telemetry') { active.add(event.requestId); times.push(Date.now()); maximum = Math.max(maximum, active.size); }
  });
  connection.events.set('Network.loadingFinished', event => active.delete(event.requestId));
  connection.events.set('Network.loadingFailed', event => active.delete(event.requestId));
  await connection.click({ tag: 'button', name: 'Server' });
  await connection.until(`Number(document.querySelector('[data-sample-count]')?.getAttribute('data-sample-count')) >= 4`);
  assert.equal(await connection.read(`[...document.querySelectorAll('[aria-pressed=true]')].some(button => button.textContent === '30 seconds')`), true);
  assert.equal(maximum, 1, 'Telemetry requests never overlap');
  assert.ok(times.length >= 4);
  assert.ok(times.slice(2).every((value, index) => value - times[index + 1] >= 700 && value - times[index + 1] <= 1800), 'Steady resource polling targets one second');
  assert.equal(await connection.read(`document.querySelectorAll('svg[role=img]').length >= 3`), true);
  for (const dark of [false, true]) {
    if (dark) await chooseTheme(connection, 'Dark');
    for (const width of [360, 768, 1280]) {
      await connection.call('Emulation.setDeviceMetricsOverride', { width, height: 1100, deviceScaleFactor: 1, mobile: false });
      await connection.read('scrollTo(0,0)'); await delay(300);
      assert.equal(await connection.read('document.documentElement.scrollWidth <= innerWidth'), true);
      await connection.screenshot(`server-charts-${dark ? 'dark' : 'light'}-${width}`);
      await connection.read(`[...document.querySelectorAll('h2')].find(heading => heading.textContent === 'Service observations').scrollIntoView({block: 'start'})`);
      await connection.screenshot(`server-services-${dark ? 'dark' : 'light'}-${width}`);
      await connection.read('window.scrollTo(0, 0)');
    }
  }
  await chooseTheme(connection, 'Light');
  connection.events.delete('Network.requestWillBeSent'); connection.events.delete('Network.loadingFinished'); connection.events.delete('Network.loadingFailed');
  await connection.click({ tag: 'button', name: 'Settings' });
  await connection.click({ tag: 'button', name: 'Security' });
  await connection.until(`document.querySelector('#security-heading') !== null`);
}

async function concurrentLoadingAndPagination(connection) {
  const paused = [];
  const accounts = Array.from({ length: 120 }, (_, index) => ({
    email: `fixture-${String(index).padStart(3, '0')}@rsalehin24.me`, display_name: `Fixture ${index}`,
    notes: '', created: 1700000000 + index, status: 'ready', credentials_present: true, storage_present: true,
    outbound_readiness: 'not_tested',
  }));
  await connection.call('Fetch.enable', { patterns: [
    { urlPattern: '*/api/accounts', requestStage: 'Request' },
    { urlPattern: '*/api/diagnostics', requestStage: 'Request' },
  ] });
  connection.events.set('Fetch.requestPaused', event => {
    if (new URL(event.request.url).pathname === '/api/accounts') {
      void connection.call('Fetch.fulfillRequest', { requestId: event.requestId, responseCode: 200,
        responseHeaders: [{ name: 'Content-Type', value: 'application/json' }],
        body: Buffer.from(JSON.stringify(accounts)).toString('base64') });
    } else paused.push(event.requestId);
  });
  await connection.click({ tag: 'button', name: 'Mailboxes' });
  await connection.until(`document.querySelector('.desktop-table tbody')?.textContent.includes('fixture-119@')`);
  assert.equal(await connection.read(`document.querySelectorAll('.desktop-table tbody tr').length`), 10);
  for (let page = 2; page <= 6; page++) {
    await connection.read(`document.querySelector('.pagination [aria-label="Go to next page"]').click()`);
    await connection.until(`document.querySelector('.pagination [aria-current=page]')?.textContent === '${page}'`);
  }
  assert.equal(await connection.read(`document.querySelectorAll('.page-gap').length`), 2);
  await connection.fill('Search mailboxes', 'fixture-119');
  await connection.until(`document.querySelectorAll('.desktop-table tbody tr').length === 1`);
  assert.equal(await connection.read(`document.querySelector('.pagination') === null`), true);
  await connection.fill('Search mailboxes', '');
  await connection.until(`document.querySelectorAll('.desktop-table tbody tr').length === 10`);
  await connection.click({ tag: 'button', name: 'Server' });
  await connection.until(`Number(document.querySelector('[data-sample-count]')?.getAttribute('data-sample-count')) >= 4`);
  assert.equal(await connection.read(`[...document.querySelectorAll('[aria-pressed=true]')].some(button => button.textContent === '30 seconds')`), true);
  assert.ok(paused.length > 0, 'Diagnostics remain deliberately paused while mailboxes and telemetry render');
  for (const requestId of paused) await connection.call('Fetch.continueRequest', { requestId });
  await connection.call('Fetch.disable'); connection.events.delete('Fetch.requestPaused');
  await connection.click({ tag: 'button', name: 'Settings' });
  await connection.click({ tag: 'button', name: 'Security' });
  await connection.until(`document.querySelector('#security-heading') !== null`);
}

async function openSettings(connection) {
  await connection.call('Fetch.enable', { patterns: [{ urlPattern: '*/api/settings/relay', requestStage: 'Request' }] });
  const request = new Promise(resolve => connection.events.set('Fetch.requestPaused', resolve));
  await connection.click({ tag: 'button', name: 'Settings' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Settings'`);
  await connection.click({ tag: 'button', name: 'Outgoing mail provider' });
  const paused = await Promise.race([request, delay(10000).then(() => { throw new Error('Relay settings load was not intercepted'); })]);
  assert.equal(await connection.read(`document.querySelector('fieldset').disabled`), true);
  assert.equal(await connection.read(`document.querySelector('fieldset input').matches(':disabled')`), true);
  assert.equal(await connection.read(`document.body.textContent.includes('Loading saved relay settings…')`), true);
  const retry = new Promise(resolve => connection.events.set('Fetch.requestPaused', resolve));
  await connection.call('Fetch.fulfillRequest', { requestId: paused.requestId, responseCode: 503, responseHeaders: [{ name: 'Content-Type', value: 'application/json' }, { name: 'Retry-After', value: '1' }], body: Buffer.from(JSON.stringify({ error: 'work_overloaded' })).toString('base64') });
  const retried = await Promise.race([retry, delay(3000).then(() => { throw new Error('Temporary GET overload was not retried'); })]);
  await connection.call('Fetch.continueRequest', { requestId: retried.requestId });
  await connection.call('Fetch.disable');
  connection.events.delete('Fetch.requestPaused');
  await connection.until(`document.querySelector('fieldset')?.disabled === false`);
}

async function forwardingAndEmailSettings(connection) {
  await connection.call('Emulation.setDeviceMetricsOverride', {width:1280,height:1000,deviceScaleFactor:1,mobile:false});
  await connection.click({tag:'button',name:'Forwarding'});
  await connection.until(`document.querySelector('h1')?.textContent === 'Forwarding'`);
  await connection.until(`!document.body.textContent.includes('Loading forwarding settings') && [...document.querySelectorAll('button')].some(button => button.textContent === 'Add forwarding' && !button.disabled)`);
  await connection.click({tag:'button',name:'Add forwarding'});
  await connection.until(`document.querySelector('[role=dialog] select') !== null`);
  await connection.choose('cloud@rsalehin24.me');
  await connection.fill('Forward to','first@example.com');
  await connection.click({tag:'button',name:'Save forwarding'});
  await connection.until(`document.querySelector('[role=dialog]') === null && document.querySelector('.desktop-table tbody')?.textContent.includes('first@example.com')`);
  await connection.call('Page.reload');
  await connection.until(`document.querySelector('.desktop-table tbody')?.textContent.includes('first@example.com')`);
  await connection.call('Page.navigate',{url:`${BASE}/mailboxes/cloud%40rsalehin24.me/configuration`});
  await connection.until(`[...document.querySelectorAll('button')].some(button => button.textContent === 'Edit forwarding' && !button.disabled)`);
  await connection.click({tag:'button',name:'Edit forwarding'});
  await connection.until(`document.querySelector('[role=dialog] input[type=email]')?.value === 'first@example.com'`);
  await connection.fill('Forward to','second@example.com');
  await connection.click({tag:'button',name:'Save forwarding'});
  await connection.until(`document.querySelector('[role=dialog]') === null && document.querySelector('.desktop-table tbody')?.textContent.includes('second@example.com')`);
  await connection.click({tag:'button',name:'Forwarding'});
  await connection.until(`document.querySelector('h1')?.textContent === 'Forwarding' && document.querySelector('.desktop-table tbody')?.textContent.includes('second@example.com')`);
  await connection.click({tag:'button',name:'Actions for cloud@rsalehin24.me'});
  await connection.until(`document.querySelector('[role=menu]') !== null`);
  await delay(500);
  await connection.screenshot('forwarding-menu');
  await connection.click({tag:'button',name:'Disable'});
  await connection.until(`document.querySelector('.desktop-table tbody')?.textContent.includes('Disabled')`);
  await connection.until(`document.querySelector('[role=menu]') === null`);
  await connection.click({tag:'button',name:'Actions for cloud@rsalehin24.me'});
  await connection.click({tag:'button',name:'Remove'});
  await connection.until(`document.querySelector('[role=dialog]') !== null`);
  await connection.click({tag:'button',name:'Remove forwarding'});
  await connection.until(`document.body.textContent.includes('No forwarding configured.') && document.querySelector('[role=dialog]') === null`);
  await connection.click({tag:'button',name:'Settings'});
  await connection.click({tag:'button',name:'Security'});
  await connection.until(`document.body.textContent.includes('Email verification codes')`);
  await connection.until(`[...document.querySelectorAll('input')].find(input => input.type==='checkbox')?.disabled === true`);
  await connection.click({tag:'button',name:'Verify administrator email delivery'});
  await connection.until(`[...document.querySelectorAll('button')].some(button => button.textContent === 'Send explicit delivery test' && !button.disabled && !button.closest('fieldset')?.disabled)`);
  await connection.click({tag:'button',name:'Send explicit delivery test'});
  await connection.until(`[...document.querySelectorAll('button')].some(button => button.textContent === 'I received this test')`);
  assert.ok(await connection.read(`document.querySelectorAll('section .desktop-table tbody tr').length >= 1 && document.querySelectorAll('section .desktop-table tbody tr').length <= 3`), 'The delivery tests card shows at most the last three');
  await connection.screenshot('delivery-tests');
  await connection.read(`[...document.querySelectorAll('button')].find(button => button.textContent === 'I received this test').click()`);
  await connection.click({tag:'button',name:'Security'});
  await connection.until(`document.body.textContent.includes('Email delivery verified')`);
  await connection.click({tag:'input',name:'Allow a code by email instead of the authenticator app'});
  await connection.until(`[...document.querySelectorAll('input')].find(input => input.type==='checkbox')?.checked === true`);
  await connection.call('Page.reload');
  await connection.until(`[...document.querySelectorAll('input')].find(input => input.type==='checkbox')?.checked === true`);
  await connection.click({tag:'input',name:'Allow a code by email instead of the authenticator app'});
  await connection.until(`[...document.querySelectorAll('input')].find(input => input.type==='checkbox')?.checked === false`);
}

async function incomingDeliveryControls(connection) {
  await connection.click({tag:'button',name:'Incoming'});
  await connection.until(`document.querySelector('h1')?.textContent === 'Incoming delivery'`);
  const panel = 'main';
  // Mail arrives directly (D-200): every mailbox is connected, none needs a Verify button.
  await connection.until(`document.querySelectorAll('${panel} .desktop-table tbody tr').length === 9`);
  assert.equal(await connection.read(`document.querySelectorAll('${panel} .desktop-table tbody tr .chip.tone-success').length`), 9);
  assert.equal(await connection.read(`document.querySelector('${panel} .chip.tone-warning') === null && document.querySelector('${panel} .desktop-table tbody tr button') === null`), true);
  await connection.read(`(() => {const select=document.querySelector('${panel} select'); select.value='5'; select.dispatchEvent(new Event('change',{bubbles:true}));})()`);
  await connection.until(`document.querySelectorAll('${panel} .desktop-table tbody tr').length === 5`);
  await connection.read(`document.querySelector('${panel} .pagination [aria-label="Go to next page"]').click()`);
  await connection.until(`document.querySelectorAll('${panel} .desktop-table tbody tr').length === 4`);
  await connection.click({tag:'button',name:'Refresh delivery'});
  assert.equal(await connection.read(`document.querySelectorAll('${panel} .desktop-table tbody tr').length`),4);
  await connection.call('Page.reload');
  await connection.until(`document.querySelector('h1')?.textContent === 'Incoming delivery' && document.querySelector('main .desktop-table tbody tr') !== null`);
  const mailbox = 'cloud@rsalehin24.me';
  let state = 'connected';
  connection.events.set('Fetch.requestPaused', async event => {
    const listing = {rules:[],revision:0,mode:'transparent',keep_local:true,connection:{configured:true,state,mailboxes:{[mailbox]:{local_delivery_verified:true}},connected_mailboxes:[mailbox]}};
    await connection.call('Fetch.fulfillRequest',{requestId:event.requestId,responseCode:200,responseHeaders:[{name:'Content-Type',value:'application/json'}],body:Buffer.from(JSON.stringify(listing)).toString('base64')});
  });
  await connection.call('Fetch.enable',{patterns:[{urlPattern:'*/api/forwarding',requestStage:'Request'}]});
  await connection.click({tag:'button',name:'Refresh delivery'});
  await connection.until(`document.querySelector('${panel} .chip.tone-success') !== null`);
  assert.equal(await connection.read(`document.querySelector('${panel} .desktop-table tbody tr')?.querySelector('button') === null`),true);
  state = 'sync_failed';
  await connection.click({tag:'button',name:'Refresh delivery'});
  await connection.until(`document.querySelector('${panel} .chip.tone-error') !== null`);
  assert.equal(await connection.read(`document.querySelector('${panel} .desktop-table tbody tr button')?.disabled`),false);
  for (const width of [360,1280]) {
    await connection.call('Emulation.setDeviceMetricsOverride',{width,height:1000,deviceScaleFactor:1,mobile:false});
    assert.equal(await connection.read('document.documentElement.scrollWidth <= innerWidth'),true);
    await connection.screenshot(`incoming-delivery-${width}`);
  }
  await connection.call('Fetch.disable');
  connection.events.delete('Fetch.requestPaused');
}

// Table headers must stay readable in the dark theme (WCAG AA, 4.5:1) on every page that has a table.
async function darkTableHeaders(connection) {
  await chooseTheme(connection, 'Dark');
  await connection.call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 1000, deviceScaleFactor: 1, mobile: false });
  const contentLeft = new Set();
  for (const page of ['Mailboxes', 'Deleted', 'Forwarding', 'Incoming', 'Outgoing', 'Backups']) {
    await connection.click({ tag: 'button', name: page });
    if (page === 'Backups') await connection.read(`document.getElementById('backup-section-backups').click()`);
    await connection.until(`document.querySelector('.mailbox-table th') !== null`);
    await connection.until(`getComputedStyle(document.querySelector('.mailbox-table th')).backgroundColor !== 'rgba(0, 0, 0, 0)'`);
    const ratio = await connection.read(`(() => {
      const channel = value => { const c = value / 255; return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
      const luminance = color => { const [r, g, b] = color.match(/[\\d.]+/g).map(Number); return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b); };
      const header = document.querySelector('.mailbox-table th');
      const background = luminance(getComputedStyle(header).backgroundColor), text = luminance(getComputedStyle(header).color);
      return (Math.max(background, text) + 0.05) / (Math.min(background, text) + 0.05);
    })()`);
    const details = await connection.read(`JSON.stringify({scheme: document.documentElement.dataset.theme, variable: getComputedStyle(document.documentElement).getPropertyValue('--surface-low'), background: getComputedStyle(document.querySelector('.mailbox-table th')).backgroundColor, text: getComputedStyle(document.querySelector('.mailbox-table th')).color})`);
    assert.ok(ratio >= 4.5, `Dark table header contrast on ${page}: ${ratio.toFixed(2)} ${details}`);
    await connection.screenshot(`table-header-dark-${page.toLowerCase()}`);
    contentLeft.add(await connection.read(`document.querySelector('main.page').getBoundingClientRect().left`));
  }
  assert.equal(contentLeft.size, 1, `Page content must not shift sideways between pages: ${[...contentLeft]}`);
}

const DOMAIN_ROW = name => `[...document.querySelectorAll('section[aria-label]')].find(section => section.getAttribute('aria-label') === ${JSON.stringify(name)})`;
const CHECK_NAMES = row => `[...(${row})?.querySelectorAll('[role=img][aria-label*=": "]') ?? []].map(item => item.getAttribute('aria-label'))`;

// The fixture re-reads this file on every lookup (01 section 6.8).
async function publishDns(records) {
  const path = resolve('build/fixture-dns.json');
  const table = JSON.parse(await readFile(path, 'utf8'));
  await writeFile(path, JSON.stringify({ ...table, ...records }));
}

// The text of the tooltip a pointer over `selector` opens.
async function hoverText(connection, selector) {
  const point = await connection.read(`(() => { const element = ${selector}; element.scrollIntoView({block: 'center'}); const box = element.getBoundingClientRect(); return {x: box.x + box.width / 2, y: box.y + box.height / 2}; })()`);
  await connection.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: point.x, y: point.y });
  await connection.until(`document.querySelector('[role=tooltip]') !== null`);
  const text = await connection.read(`document.querySelector('[role=tooltip]').textContent`);
  await connection.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 1, y: 1 });
  await connection.until(`document.querySelector('[role=tooltip]') === null`);
  return text;
}

async function signInWithRecoveryCode(connection, fixture, code) {
  await connection.fill('Master password', fixture.password);
  await connection.click({ tag: 'button', name: 'Continue securely' });
  await connection.until(`document.querySelector('h1')?.textContent === 'One more step'`);
  await connection.click({ tag: 'button', name: 'Use a recovery code' });
  await connection.fill('Recovery code', code);
  await connection.click({ tag: 'button', name: 'Verify and sign in' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Overview'`);
}

// Domains is its own page with a sidebar link (D-231).
async function openDomains(connection) {
  await connection.click({ tag: 'button', name: 'Domains' });
  await connection.until(`location.pathname === '/domains' && document.querySelector('h1')?.textContent === 'Domains' && ${DOMAIN_ROW('rsalehin24.me')} !== undefined`);
}

async function addDomain(connection, fixture, label) {
  await connection.click({ tag: 'button', name: 'Add Domain' });
  await connection.until(`document.querySelector('#add-domain-title') !== null`);
  const addDisabled = `[...document.querySelectorAll('[role=dialog] button')].find(button => button.textContent === 'Add Domain').disabled`;
  for (const bad of ['mail', 'Mail', 'a.b', 'www', '-x']) {
    await connection.fill('Subdomain', bad);
    assert.equal(await connection.read(addDisabled), true, `Add Domain refused for ${bad}`);
  }
  await connection.fill('Subdomain', label);
  assert.equal(await connection.read(`document.querySelector('[role=dialog] [aria-label=Preview]').textContent`), `${label}.rsalehin24.me`);
  await connection.click({ tag: 'button', name: 'Add Domain' });
  if (await connection.read(`document.querySelector('#confirm-title') === null`)) await connection.until(`document.querySelector('#confirm-title') !== null || document.querySelector('#add-domain-title') === null`);
  if (await connection.read(`document.querySelector('#confirm-title') !== null`)) {
    await connection.fill('Master password', fixture.password);
    await connection.click({ tag: 'button', name: 'Confirm' });
  }
  await connection.until(`document.querySelector('[role=dialog]') === null && ${DOMAIN_ROW(`${label}.rsalehin24.me`)} !== undefined`);
}

// Settings > Domains, Add and Delete Domain, the Domain select (01 sections 5 and 6.7; no Routing item, D-217).
async function domainsFlows(connection, fixture) {
  await signInWithRecoveryCode(connection, fixture, fixture.recovery_codes.at(-2));
  await connection.call('Browser.grantPermissions', { origin: BASE, permissions: ['clipboardReadWrite', 'clipboardSanitizedWrite'] });
  // The clipboard needs a focused page, which headless Chrome only has when emulated.
  await connection.call('Emulation.setFocusEmulationEnabled', { enabled: true });
  await openDomains(connection);
  await connection.call('Page.reload');
  await connection.until(`location.pathname === '/domains' && document.querySelector('.nav-item[aria-current=page]')?.textContent === 'Domains' && ${DOMAIN_ROW('rsalehin24.me')} !== undefined`);
  const primary = DOMAIN_ROW('rsalehin24.me');
  await connection.click({ tag: 'button', name: 'Check Again rsalehin24.me' });
  await connection.until(`${CHECK_NAMES(primary)}.join() === 'MX: ok,SPF: ok,DKIM: ok,DMARC: ok'`);
  assert.equal(await connection.read(`${primary}.textContent.includes('Primary') && ${primary}.textContent.includes('Active')`), true);
  assert.equal(await connection.read(`${primary}.querySelector('[aria-label^="Delete Domain"]') === null`), true, 'The primary has no Delete');
  assert.match(await connection.read(`${primary}.querySelector('[aria-label$=" mailboxes"]').getAttribute('aria-label')`), /^[1-9]\d* mailboxes$/);
  assert.equal(await hoverText(connection, `${primary}.querySelector('[aria-label="SPF: ok"]')`), 'SPF includes Brevo: OK');

  // A new subdomain is pending until its SPF and DKIM records exist.
  await addDomain(connection, fixture, 'library');
  const library = DOMAIN_ROW('library.rsalehin24.me');
  await connection.until(`${library}.textContent.includes('Pending')`);
  await delay(5500); // the server keeps 5 s between owner checks of one domain
  await connection.click({ tag: 'button', name: 'Check Again library.rsalehin24.me' });
  await connection.until(`${CHECK_NAMES(library)}.join() === 'MX: ok,SPF: fail,DKIM: fail,DMARC: ok'`);
  assert.equal(await hoverText(connection, `${library}.querySelector('[aria-label="DKIM: fail"]')`), 'Brevo DKIM key published: Failed, record missing');
  if (await connection.read(`${library}.querySelector('code') === null`)) await connection.click({ tag: 'button', name: 'Records To Add' });
  await connection.until(`${library}.querySelectorAll('code').length === 2`);
  assert.deepEqual(await connection.read(`[...${library}.querySelectorAll('.chip')].map(chip => chip.textContent).filter(text => ['TXT', 'CNAME', 'MX'].includes(text))`), ['TXT', 'CNAME']);
  await connection.click({ tag: 'button', name: 'Copy TXT value for library.rsalehin24.me' });
  await connection.until(`navigator.clipboard.readText().then(text => text === ${library}.querySelector('code').textContent)`);
  // A tooltip left open would keep its position from this width while the layout is measured at others.
  await connection.read('document.activeElement.blur()');
  await connection.call('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 1, y: 1 });
  await connection.until(`document.querySelector('[role=tooltip]') === null`);
  for (const width of [360, 768, 1280]) {
    await connection.call('Emulation.setDeviceMetricsOverride', { width, height: 1000, deviceScaleFactor: 1, mobile: false });
    assert.equal(await connection.read('document.documentElement.scrollWidth <= innerWidth'), true, `No overflow at ${width}`);
    await connection.screenshot(`domains-${width}`);
  }

  // Publishing the records makes it active.
  await publishDns({
    'library.rsalehin24.me': { mx: ['mail.rsalehin24.me'], txt: ['v=spf1 include:spf.brevo.com ~all'] },
    'brevo1._domainkey.library.rsalehin24.me': { cname: ['b1.library-rsalehin24-me.dkim.brevo.com'] },
  });
  await delay(5500);
  await connection.click({ tag: 'button', name: 'Check Again library.rsalehin24.me' });
  await connection.until(`${CHECK_NAMES(library)}.join() === 'MX: ok,SPF: ok,DKIM: ok,DMARC: ok' && ${library}.textContent.includes('Active')`);
  assert.equal(await connection.read(`${library}.querySelector('code') === null`), true, 'No records to add once every check passes');

  // The Domain select: primary first and preselected; a mailbox on the subdomain.
  await openMailboxes(connection);
  await connection.click({ tag: 'button', name: 'New mailbox' });
  await connection.until(`document.querySelector('[role=dialog] select')?.selectedOptions[0]?.textContent === 'rsalehin24.me'`);
  assert.deepEqual(await connection.options(), ['rsalehin24.me', 'library.rsalehin24.me']);
  await connection.choose('library.rsalehin24.me');
  await connection.fill('Username prefix', 'no-reply');
  await connection.fill('Mailbox password', 'synthetic no-reply password 42');
  assert.equal(await connection.read(`document.querySelector('[role=dialog]').textContent.includes('no-reply@library.rsalehin24.me')`), true);
  await connection.click({ tag: 'button', name: 'Create mailbox' });
  await connection.until(`document.querySelector('[role=dialog]') === null && document.querySelector('a[href="/mailboxes/no-reply%40library.rsalehin24.me/details"]') !== null`);

  // The top-bar domain switcher limits Mailboxes and Outgoing to the picked domain (D-227).
  const SWITCH = `document.querySelector('.domain-switch select')`;
  const pick = value => connection.read(`(() => { const select = ${SWITCH}; select.value = ${JSON.stringify(value)}; select.dispatchEvent(new Event('change', {bubbles: true})); })()`);
  await connection.until(`[...(${SWITCH}?.options ?? [])].map(option => option.textContent).join() === 'All domains,rsalehin24.me,library.rsalehin24.me'`);
  await pick('library.rsalehin24.me');
  await connection.until(`document.querySelectorAll('.desktop-table tbody tr').length === 1 && document.querySelector('a[href="/mailboxes/no-reply%40library.rsalehin24.me/details"]') !== null`);
  await connection.click({ tag: 'button', name: 'Outgoing' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Outgoing delivery' && document.querySelectorAll('.desktop-table tbody tr').length === 1`);
  assert.equal(await connection.read(`${SWITCH}.value`), 'library.rsalehin24.me', 'The picked domain stays across pages');
  await pick('');
  await connection.until(`document.querySelectorAll('.desktop-table tbody tr').length > 1`);

  // A pending domain needs "Create anyway"; a domain with a mailbox cannot be deleted.
  await openDomains(connection);
  await addDomain(connection, fixture, 'cloud');
  await connection.until(`${DOMAIN_ROW('library.rsalehin24.me')}.querySelector('[aria-label="Delete Domain library.rsalehin24.me"]')?.disabled === true`);
  assert.equal(await hoverText(connection, `${DOMAIN_ROW('library.rsalehin24.me')}.querySelector('[aria-label="Delete Domain library.rsalehin24.me"]').parentElement`), 'Delete its mailboxes first');
  await openMailboxes(connection);
  await connection.click({ tag: 'button', name: 'New mailbox' });
  await connection.until(`document.querySelector('[role=dialog] select')?.selectedOptions[0]?.textContent === 'rsalehin24.me'`);
  await connection.until(`[...document.querySelector('[role=dialog] select').options].some(option => option.textContent === 'cloud.rsalehin24.me (Pending)')`);
  await connection.choose('cloud.rsalehin24.me (Pending)');
  await connection.fill('Username prefix', 'news');
  await connection.fill('Mailbox password', 'synthetic news password 4242');
  const createDisabled = `[...document.querySelectorAll('[role=dialog] button')].find(button => button.textContent === 'Create mailbox').disabled`;
  await connection.until(`document.querySelector('[role=dialog]').textContent.includes('This domain is not ready yet')`);
  assert.equal(await connection.read(createDisabled), true, 'Create is blocked for a pending domain');
  await connection.click({ tag: 'input', name: 'Create anyway' });
  assert.equal(await connection.read(createDisabled), false);
  await connection.click({ tag: 'button', name: 'Close' });
  await connection.until(`document.querySelector('[role=dialog]') === null`);

  // Deleting an unused domain asks for its name, then for re-authentication.
  await openDomains(connection);
  await connection.click({ tag: 'button', name: 'Delete Domain cloud.rsalehin24.me' });
  await connection.until(`document.querySelector('#delete-domain-title') !== null`);
  const deleteDisabled = `[...document.querySelectorAll('[role=dialog] button')].find(button => button.textContent === 'Delete Domain').disabled`;
  await connection.fill('Type the domain name to confirm', 'cloud');
  assert.equal(await connection.read(deleteDisabled), true);
  await connection.fill('Type the domain name to confirm', 'cloud.rsalehin24.me');
  await connection.click({ tag: 'button', name: 'Delete Domain' });
  await connection.until(`document.querySelector('#reauth-title') !== null`);
  await connection.fill('Master password', fixture.password);
  await connection.click({ tag: 'button', name: 'Verify password' });
  await connection.until(`[...document.querySelectorAll('button')].some(button => button.textContent === 'Recovery code')`);
  await connection.click({ tag: 'button', name: 'Recovery code' });
  await connection.fill('Recovery code', fixture.recovery_codes.at(-3));
  await connection.click({ tag: 'button', name: 'Verify second factor' });
  await connection.until(`document.querySelector('[role=dialog]') === null && ${DOMAIN_ROW('cloud.rsalehin24.me')} === undefined`);
  assert.equal(await connection.read(STORED_DATA), 0);
}

// Re-authenticates with the master password and recovery code `code` when a change asks for it.
async function reauthenticateIfAsked(connection, fixture, code) {
  await connection.until(`document.querySelector('#reauth-title') !== null || document.querySelector('[role=dialog]') === null`);
  if (await connection.read(`document.querySelector('#reauth-title') === null`)) return;
  await connection.fill('Master password', fixture.password);
  await connection.click({ tag: 'button', name: 'Verify password' });
  await connection.until(`[...document.querySelectorAll('button')].some(button => button.textContent === 'Recovery code')`);
  await connection.click({ tag: 'button', name: 'Recovery code' });
  await connection.fill('Recovery code', code);
  await connection.click({ tag: 'button', name: 'Verify second factor' });
}

// Automatic DNS (7.15, D-232): with Cloudflare connected, a new subdomain gets its records
// (the fixture's Cloudflare double writes them into its DNS answers); deleting it takes them away.
async function automaticDnsFlows(connection, fixture) {
  const token = 'synthetic-cloudflare-token';
  const services = `[...document.querySelectorAll('.automatic-services li')].map(item => item.textContent)`;
  await openDomains(connection);
  await connection.until(`${services}.join('|') === 'Cloudflare DNSNot connectedOpen Cloudflare DNS|Brevo API keyNot savedOpen Outgoing Mail Provider'`);
  // Both services are entered in Settings; the Domains page links to the matching tab.
  await connection.click({ tag: 'button', name: 'Open Cloudflare DNS' });
  await connection.until(`location.search === '?tab=cloudflare' && document.querySelector('[role=tab][aria-selected=true]')?.textContent === 'Cloudflare DNS'`);
  await connection.fill('Cloudflare zone ID', '0123456789abcdef0123456789abcdef');
  await connection.fill('Cloudflare API token', token);
  await connection.click({ tag: 'button', name: 'Save Cloudflare Token' });
  await reauthenticateIfAsked(connection, fixture, fixture.recovery_codes.at(-4));
  await connection.until(`document.querySelector('[role=dialog]') === null && document.querySelector('#settings-panel-cloudflare')?.textContent.includes('Connected') === true`);
  assert.equal(await connection.read(`document.documentElement.outerHTML.includes('${token}')`), false, 'The token is never shown again');
  await openDomains(connection);
  await connection.until(`${services}[0] === 'Cloudflare DNSConnectedOpen Cloudflare DNS'`);
  await addDomain(connection, fixture, 'auto');
  const auto = DOMAIN_ROW('auto.rsalehin24.me');
  // No Brevo API key in this run: Cloudflare is done, Brevo is left to the owner.
  await connection.until(`${auto}?.textContent.includes('Brevo Needed') === true`);
  await delay(5500);
  await connection.click({ tag: 'button', name: 'Check Again auto.rsalehin24.me' });
  await connection.until(`${CHECK_NAMES(auto)}.includes('MX: ok') && ${CHECK_NAMES(auto)}.includes('SPF: ok')`);
  await connection.screenshot('domains-automatic');
  await connection.click({ tag: 'button', name: 'Delete Domain auto.rsalehin24.me' });
  await connection.until(`document.querySelector('#delete-domain-title') !== null`);
  await connection.fill('Type the domain name to confirm', 'auto.rsalehin24.me');
  await connection.click({ tag: 'button', name: 'Delete Domain' });
  await reauthenticateIfAsked(connection, fixture, fixture.recovery_codes.at(-5));
  await connection.until(`document.querySelector('[role=dialog]') === null && ${auto} === undefined`);
  const answers = JSON.parse(await readFile(resolve('build/fixture-dns.json'), 'utf8'));
  assert.equal(answers['auto.rsalehin24.me'], undefined, 'Deleting the domain removed its records');
}

// The Setup checklist (R9 10.2): Cloudflare is connected by now; the names are pointed at the
// fixture's address, backups are saved, and finishing waits for a certificate.
async function setupChecklistFlows(connection) {
  const steps = `Object.fromEntries([...document.querySelectorAll('.automatic-services li')].map(item => [item.querySelector('.automatic-service').textContent, item.querySelector('.status').textContent]))`;
  const finishDisabled = `[...document.querySelectorAll('button')].find(button => button.textContent === 'Finish Setup').disabled`;
  await connection.click({ tag: 'button', name: 'Setup' });
  await connection.until(`location.pathname === '/setup' && document.querySelector('h1')?.textContent === 'Setup'`);
  await connection.until(`${steps}['Cloudflare DNS'] === 'Done'`);
  assert.equal(await connection.read(finishDisabled), true);
  await connection.click({ tag: 'button', name: 'Point Names Here' });
  await connection.until(`${steps}['Names: mail.rsalehin24.me, admin.mail.rsalehin24.me'] === 'Done'`);
  assert.equal(await connection.read(finishDisabled), true, 'Finishing still waits for the certificate');
  await connection.click({ tag: 'button', name: 'Set Up Backups' });
  await connection.until(`document.querySelector('#backup-title') !== null`);
  await connection.fill('R2 endpoint', 'account.r2.cloudflarestorage.com');
  await connection.fill('Bucket', 'mail-backup');
  await connection.fill('R2 access key ID', 'synthetic-key-id');
  await connection.fill('R2 secret access key', 'synthetic-key-secret');
  await connection.fill('Backup password', 'a synthetic backup password');
  await connection.click({ tag: 'button', name: 'Save Backups' });
  await connection.until(`document.querySelector('[role=dialog]') === null && ${steps}['Backups'] === 'Done'`);
  assert.equal(await connection.read(`document.documentElement.outerHTML.includes('synthetic-key-secret')`), false, 'Secrets are never shown again');
  await connection.screenshot('setup-checklist');
}

async function verify(connection, report) {
  const fixture = JSON.parse(await readFile(resolve('build/ui-fixture.json'), 'utf8'));
  report.fixture = fixture.scope;
  await connection.call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 1000, deviceScaleFactor: 1, mobile: false });
  await connection.call('Page.enable');
  // Every Content-Security-Policy violation of the whole run (01 section 7.4); there must be none.
  const violations = [];
  connection.events.set('Log.entryAdded', ({ entry }) => { if (/Content.Security.Policy/i.test(entry.text)) violations.push(entry.text); });
  await connection.call('Log.enable');
  await connection.call('Page.navigate', { url: `${BASE}/backups` });
  await connection.until(`document.querySelector('h1')?.textContent === 'Welcome back'`);
  assert.equal(await connection.read(`document.querySelector('input[type=password]').type`), 'password');
  await connection.screenshot('login');
  await connection.fill('Master password', fixture.password);
  await connection.click({ tag: 'button', name: 'Continue securely' });
  await connection.until(`document.querySelector('h1')?.textContent === 'One more step'`);
  assert.equal(await connection.read(`document.querySelector('input[type=password]') === null`), true);
  await connection.fill('Digit 1 of 6', await freshTotpCode(fixture.totp_secret, fixture.totp_used_step));
  await connection.click({ tag: 'button', name: 'Verify and sign in' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Overview'`);
  assert.equal(await connection.read('location.pathname'), '/', 'Signing in always opens the Overview, even from a deep link');
  await connection.until(`document.body.textContent.includes('Healthy') && document.querySelector('a[href="/backups"]') !== null`);
  await connection.screenshot('overview');
  // Overview lists every domain; the rail shows labels beside icons and folds to icons only.
  await connection.until(`[...document.querySelectorAll('.overview-domains li')].map(item => item.querySelector('.overview-domain-name').textContent).join() === 'rsalehin24.me'`);
  // The fixture is a server whose setup is not finished, so Setup comes first (R9 10.2).
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.rail .nav-item')].slice(0, 4).map(item => item.textContent)`), ['Setup', 'Overview', 'Domains', 'Mailboxes']);
  const railWidth = `document.querySelector('.rail').getBoundingClientRect().width`;
  assert.equal(await connection.read(railWidth), 232);
  await connection.click({ tag: 'button', name: 'Hide navigation labels' });
  await connection.until(`${railWidth} === 72 && localStorage.getItem('navigation') === 'icons'`);
  await connection.screenshot('rail-icons');
  await connection.click({ tag: 'button', name: 'Show navigation labels' });
  await connection.until(`${railWidth} === 232 && localStorage.getItem('navigation') === null`);
  await openMailboxes(connection);
  assert.equal(await connection.read(`document.querySelectorAll('.desktop-table tbody tr').length`), 8);
  assert.equal(await connection.read(`document.cookie.includes('mail_admin')`), false);
  await connection.read(`(() => {const select = document.querySelector('.table-pagination select'); select.value = '5'; select.dispatchEvent(new Event('change', {bubbles: true}));})()`);
  await connection.until(`document.querySelectorAll('.desktop-table tbody tr').length === 5`);
  await connection.read(`document.querySelector('.pagination [aria-label="Go to next page"]').click()`);
  await connection.until(`document.querySelectorAll('.desktop-table tbody tr').length === 3`);
  await connection.read(`document.querySelector('.pagination [aria-label="Go to first page"]').click()`);
  await connection.until(`document.querySelectorAll('.desktop-table tbody tr').length === 5`);
  await connection.read(`(() => {const select = document.querySelector('.table-pagination select'); select.value = '10'; select.dispatchEvent(new Event('change', {bubbles: true}));})()`);
  await connection.until(`document.querySelectorAll('.desktop-table tbody tr').length === 8`);
  await connection.read('window.scrollTo(0, 0)');
  await responsive(connection);
  await connection.click({ tag: 'button', name: 'New mailbox' });
  await connection.until(`document.querySelector('[role=dialog]') !== null`);
  await connection.screenshot('new-mailbox');
  await connection.click({ tag: 'button', name: 'Close' });
  await connection.until(`document.querySelector('[role=dialog]') === null`);
  await mailboxFlows(connection, fixture);
  await connection.click({ tag: 'button', name: 'Outgoing' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Outgoing delivery'`);
  await connection.until(`document.querySelector('.mailbox-table') !== null && document.body.textContent.includes('Verify all')`);
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.desktop-table th')].map(cell => cell.textContent.trim())`), ['Mailbox', 'Sending', 'Actions']);
  assert.equal(await connection.read(`document.querySelectorAll('.desktop-table tbody tr .chip').length === document.querySelectorAll('.desktop-table tbody tr').length`), true);
  await connection.screenshot('outgoing');
  await openSettings(connection);
  await relayFlows(connection, fixture);
  await verificationFlows(connection);
  await recoveryControls(connection);
  await settingsTabs(connection);
  await securityAndServer(connection);
  await focusFlows(connection);
  await forwardingAndEmailSettings(connection);
  await incomingDeliveryControls(connection);
  await concurrentLoadingAndPagination(connection);
  await connection.screenshot('settings');
  await chooseTheme(connection, 'Dark');
  await connection.screenshot('settings-dark');
  await darkTableHeaders(connection);
  await connection.click({ tag: 'button', name: 'Sign out' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Welcome back'`);
  assert.equal(await connection.read(`document.querySelectorAll('[role=dialog]').length`), 0);
  await domainsFlows(connection, fixture);
  await automaticDnsFlows(connection, fixture);
  await setupChecklistFlows(connection);
  assert.deepEqual(violations, [], 'No Content-Security-Policy violations');
  await webmailFlows(connection, fixture, violations);
}

const profile = await mkdtemp(`${tmpdir()}/mail-admin-browser-`);
const reservation = createServer();
await new Promise((resolve, reject) => { reservation.once('error', reject); reservation.listen(8765, '127.0.0.1', resolve); });
await new Promise(resolve => reservation.close(resolve));
await rm(resolve('build/ui-fixture.json'), { force: true });
const server = spawn(FIXTURE, [], { stdio: 'ignore' });
for (let attempt = 0; attempt < 200; attempt++) {
  if (server.exitCode !== null) throw new Error('Synthetic fixture server failed');
  try {
    const { certificate } = JSON.parse(await readFile(resolve('build/ui-fixture.json'), 'utf8'));
    if ((await fixtureGet('/api/status', certificate)).status === 200) break;
  } catch (error) { if (attempt === 199) throw error; }
  await delay(50);
}
const executable = process.env.MAIL_ADMIN_CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
// Inside tools/browser_sandbox.sh this runs as the namespace's root, where Chrome's own sandbox
// cannot start; the throwaway profile only ever loads the local fixture.
const rootOnly = process.getuid?.() === 0 ? ['--no-sandbox'] : [];
const chrome = spawn(executable, ['--headless', ...rootOnly, '--remote-debugging-port=0', '--ignore-certificate-errors', `--user-data-dir=${profile}`, '--no-first-run', '--disable-background-networking', '--disable-sync', 'about:blank'], { stdio: 'ignore' });
let connection;
const report = { scope: 'local synthetic UI checks against the Rust router and embedded-UI files; not release qualification', started_at_utc: new Date().toISOString(), result: 'fail' };
try {
  connection = await connect(profile);
  await verify(connection, report);
  report.result = 'pass';
} catch (error) {
  if (connection) await connection.screenshot(`failure-${Date.now()}`);
  console.error(error.stack);
  report.reason = error.message;
  process.exitCode = 1;
} finally {
  connection?.socket.close();
  chrome.kill('SIGTERM');
  await new Promise(resolve => chrome.once('exit', resolve));
  server.kill('SIGTERM');
  await new Promise(resolve => server.once('exit', resolve));
  await rm(profile, { recursive: true, force: true });
  report.completed_at_utc = new Date().toISOString();
  await writeFile(resolve('build/browser-checks.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(JSON.stringify(report));
}
