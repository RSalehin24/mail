// Webmail checks (R9 10.5) against the UI fixture's webmail on https://localhost:8766 (same
// sandbox, synthetic mail only): sign-in, the three panes, reading (the HTML frame is sandboxed,
// its refresh, pixel and script stay off), replies, conversations, attachments, labels, search,
// paging, drafts, uploads, live updates, settings, phone/tablet/desktop in light and dark.
import assert from 'node:assert/strict';
import { writeFile, rm } from 'node:fs/promises';
import { resolve } from 'node:path';

const ROWS = `document.querySelectorAll('.wm-list .wm-row')`;
const subjects = `[...document.querySelectorAll('.wm-list .wm-subject')].map(subject => subject.textContent)`;
const toast = text => `document.querySelector('.toast')?.textContent.includes(${JSON.stringify(text)})`;

async function folder(connection, name) {
  await connection.read(`[...document.querySelectorAll('.wm-sidebar .wm-nav-button')].find(button => button.querySelector('.grow').textContent === ${JSON.stringify(name)}).click()`);
  await connection.until(`document.querySelector('.wm-sidebar .wm-nav-item.active .grow')?.textContent === ${JSON.stringify(name)}`);
}

async function open(connection, subject) {
  await connection.until(`${subjects}.includes(${JSON.stringify(subject)})`);
  await connection.read(`[...document.querySelectorAll('.wm-row-open')].find(row => row.querySelector('.wm-subject').textContent === ${JSON.stringify(subject)}).click()`);
  await connection.until(`document.querySelector('.wm-message-subject')?.textContent === ${JSON.stringify(subject)}`);
}

async function signIn(connection, webmail) {
  await connection.call('Page.navigate', { url: webmail.url });
  await connection.until(`document.querySelector('h1')?.textContent === 'Sign In'`);
  await connection.screenshot('webmail-sign-in');
  await connection.fill('Email Address', webmail.address);
  await connection.fill('Password', 'wrong password');
  await connection.click({ tag: 'button', name: 'Sign In' });
  await connection.until(`document.querySelector('.alert')?.textContent.includes('Wrong address or password.')`);
  await connection.fill('Password', webmail.password);
  await connection.click({ tag: 'button', name: 'Sign In' });
  await connection.until(`${ROWS}.length === 50`);
  assert.equal(await connection.read(`document.cookie`), '', 'The session cookie is not readable by scripts');
}

async function layout(connection) {
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.wm-sidebar .wm-nav-list')[0].querySelectorAll('.grow')].map(name => name.textContent)`),
    ['Inbox', 'Unread', 'Drafts', 'Sent', 'Archive', 'Spam', 'Trash']);
  assert.equal(await connection.read(`document.querySelector('.wm-sidebar .wm-count')?.textContent`), '3', 'Three unread in the Inbox');
  assert.deepEqual(await connection.read(`${subjects}.slice(0, 3)`), ['December news', 'Lunch on Friday?', 'Invoice 2026-11']);
  assert.equal(await connection.read(`document.querySelector('.wm-row').classList.contains('unread')`), true);
  assert.equal(await connection.read(`document.querySelector('.wm-paging .small')?.textContent`), '1–50 of 68');
  await connection.screenshot('webmail-inbox');
}

async function htmlMail(connection, newsletter) {
  await open(connection, newsletter);
  await connection.until(`document.querySelector('iframe.wm-frame') !== null`);
  const frame = `document.querySelector('iframe.wm-frame')`;
  assert.equal(await connection.read(`${frame}.getAttribute('sandbox')`), 'allow-popups allow-popups-to-escape-sandbox');
  assert.equal(await connection.read(`${frame}.contentDocument`), null, 'The frame is not same-origin with the page');
  const served = await connection.read(`fetch(${frame}.src).then(async response => ({ policy: response.headers.get('content-security-policy'), framing: response.headers.get('x-frame-options'), prefetch: response.headers.get('x-dns-prefetch-control'), body: await response.text() }))`);
  assert.match(served.policy, /^sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'self'$/);
  assert.equal(served.framing, 'SAMEORIGIN');
  assert.equal(served.prefetch, 'off');
  assert.ok(served.body.startsWith('<base target="_blank">'), served.body);
  assert.ok(!/<meta/i.test(served.body), 'The refresh is removed');
  await new Promise(done => setTimeout(done, 500));
  assert.notEqual(await connection.read('document.title'), 'script ran');
  assert.equal(await connection.read('location.host'), 'localhost:8766', 'The page stays where it is');
  await connection.until(`!document.querySelector('.wm-row.selected').classList.contains('unread')`);
  await connection.screenshot('webmail-html');
  await connection.click({ tag: 'button', name: 'Show Images' });
  await connection.until(`${frame}.src.endsWith('?images=true')`);
}

async function replyAndConversation(connection) {
  await open(connection, 'Lunch on Friday?');
  await connection.click({ tag: 'button', name: 'Reply' });
  await connection.until(`document.querySelector('[role=dialog] h2')?.textContent === 'Reply'`);
  await connection.until(`[...document.querySelectorAll('[role=dialog] textarea')].some(area => area.value.includes('> Are you free for lunch on Friday?'))`);
  assert.equal(await connection.read(`[...document.querySelectorAll('[role=dialog] input')].find(input => input.labels[0]?.textContent === 'To').value`), 'ann@example.net');
  await connection.screenshot('webmail-reply');
  await connection.click({ tag: 'button', name: 'Send' });
  await connection.until(toast('Sent'));
  await folder(connection, 'Sent');
  await connection.until(`${subjects}.includes('Re: Lunch on Friday?')`);
  await open(connection, 'Re: Launch plan');
  await connection.until(`document.querySelectorAll('.wm-thread li').length === 2`);
  await connection.screenshot('webmail-conversation');
}

async function filesLabelsSearchAndPaging(connection) {
  await folder(connection, 'Inbox');
  await open(connection, 'Invoice 2026-11');
  await connection.until(`document.querySelectorAll('.wm-files a[download]').length === 2`);
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.wm-files a')].map(link => link.getAttribute('download'))`), ['invoice-2026-11.pdf', 'usage.csv']);
  assert.equal(await connection.read(`document.querySelector('.wm-message .chip')?.textContent`), 'Clients');
  await connection.read(`[...document.querySelectorAll('.wm-sidebar .wm-nav-button')].find(button => button.querySelector('.grow')?.textContent === 'Clients').click()`);
  await connection.until(`location.pathname.startsWith('/label/') && ${ROWS}.length === 2`);
  await connection.fill('Search Mail', 'invoice');
  await connection.read(`document.querySelector('.wm-search').requestSubmit()`);
  await connection.until(`location.pathname === '/search/invoice' && ${subjects}.join() === 'Invoice 2026-11'`);
  await folder(connection, 'Inbox');
  await connection.until(`document.querySelector('.wm-paging .small')?.textContent.startsWith('1–50')`);
  await connection.click({ tag: 'button', name: 'Older' });
  await connection.until(`document.querySelector('.wm-paging .small')?.textContent.startsWith('51–')`);
  // Opening a message keeps the list where it was (review 2026-12-05).
  await connection.read(`document.querySelector('.wm-row-open').click()`);
  await connection.until(`location.search.startsWith('?m=') && document.querySelector('.wm-message-subject') !== null`);
  await new Promise(done => setTimeout(done, 300));
  assert.ok((await connection.read(`document.querySelector('.wm-paging .small').textContent`)).startsWith('51–'), 'Still on the second page');
  await connection.click({ tag: 'button', name: 'Newer' });
  await connection.until(`document.querySelector('.wm-paging .small')?.textContent.startsWith('1–50')`);
}

async function draftsUploadsAndLiveUpdates(connection, webmail) {
  await folder(connection, 'Drafts');
  await open(connection, 'Quarterly notes');
  await connection.click({ tag: 'button', name: 'Edit Draft' });
  await connection.until(`[...document.querySelectorAll('[role=dialog] input')].find(input => input.labels[0]?.textContent === 'Bcc')?.value === 'records@example.com'`);
  await connection.click({ tag: 'button', name: 'Discard' });
  await connection.until(`document.querySelector('[role=dialog]') === null`);
  await folder(connection, 'Inbox');
  await connection.click({ tag: 'button', name: 'Compose' });
  await connection.until(`document.querySelector('[role=dialog] h2')?.textContent === 'New Message'`);
  await connection.fill('To', webmail.address);
  await connection.fill('Subject', 'Note to self');
  const file = resolve('build/webmail-upload.txt');
  await writeFile(file, 'synthetic attachment\n');
  const { root } = await connection.call('DOM.getDocument', { depth: -1, pierce: true });
  const { nodeId } = await connection.call('DOM.querySelector', { nodeId: root.nodeId, selector: '[role=dialog] input[type=file]' });
  await connection.call('DOM.setFileInputFiles', { nodeId, files: [file] });
  await connection.until(`document.querySelector('[role=dialog] .wm-file')?.textContent.includes('webmail-upload.txt') && !document.querySelector('[role=dialog] .wm-file .spinner')`);
  await connection.screenshot('webmail-compose');
  await connection.click({ tag: 'button', name: 'Send' });
  await connection.until(toast('Sent'));
  // The new mail arrives in the open Inbox through the live updates, without a reload.
  await connection.until(`${subjects}[0] === 'Note to self'`);
  await rm(file, { force: true });
}

// Owner requests 2026-12-05: Unread across folders; label many messages at once from a search.
async function unreadAndBulkLabels(connection) {
  await folder(connection, 'Unread');
  await connection.until(`location.pathname === '/unread' && ${ROWS}.length > 0 && [...${ROWS}].every(row => row.classList.contains('unread'))`);
  await connection.screenshot('webmail-unread');
  await connection.fill('Search Mail', 'bob@example.org');
  await connection.read(`document.querySelector('.wm-search').requestSubmit()`);
  await connection.until(`location.pathname.startsWith('/search/') && ${ROWS}.length > 2`);
  const found = await connection.read(`${ROWS}.length`);
  await connection.click({ tag: 'input', name: 'Select All' });
  await connection.until(`document.querySelector('.wm-bulk')?.textContent.includes('${found} Selected')`);
  await connection.screenshot('webmail-bulk');
  await connection.click({ tag: 'button', name: 'Add Label' });
  await connection.click({ tag: 'button', name: 'Clients' });
  await connection.until(toast('Labelled Clients'));
  await connection.read(`[...document.querySelectorAll('.wm-sidebar .wm-nav-button')].find(button => button.querySelector('.grow')?.textContent === 'Clients').click()`);
  await connection.until(`location.pathname.startsWith('/label/') && ${ROWS}.length === ${found} + 2`);
}

// Icons only: every entry keeps its name for screen readers and on hover, and no two labels
// share a mark.
async function collapsedFolders(connection) {
  await connection.click({ tag: 'button', name: 'New Label' });
  await connection.fill('Name', 'Contracts');
  await connection.click({ tag: 'button', name: 'Save' });
  await connection.until(`document.querySelectorAll('.wm-sidebar .wm-tag').length === 2`);
  await connection.click({ tag: 'button', name: 'Collapse Folders' });
  await connection.until(`document.querySelector('.wm-sidebar').getBoundingClientRect().width === 72 && localStorage.getItem('navigation') === 'icons'`);
  const marks = await connection.read(`[...document.querySelectorAll('.wm-sidebar .wm-tag')].map(tag => tag.textContent + ' ' + getComputedStyle(tag).backgroundColor)`);
  assert.deepEqual(marks.map(mark => mark.split(' ')[0]), ['Cl', 'Co']);
  assert.equal(new Set(marks).size, marks.length, 'Each label has its own mark');
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.wm-sidebar .wm-nav-button')].map(button => button.querySelector('.visually-hidden')?.textContent)`),
    ['Inbox', 'Unread', 'Drafts', 'Sent', 'Archive', 'Spam', 'Trash', 'Clients', 'Contracts']);
  assert.equal(await connection.read(`[...document.querySelectorAll('[aria-describedby]')].some(element => element.getAttribute('aria-describedby').split(' ').some(id => document.getElementById(id)?.textContent === 'Contracts'))`), true, 'The full label name is the tooltip');
  await connection.screenshot('webmail-collapsed');
  await connection.click({ tag: 'button', name: 'Expand Folders' });
  await connection.until(`document.querySelector('.wm-sidebar').getBoundingClientRect().width === 240 && localStorage.getItem('navigation') === null`);
}

async function settings(connection) {
  await connection.click({ tag: 'button', name: 'Settings' });
  await connection.until(`[...document.querySelectorAll('[role=dialog] input')].some(input => input.labels[0]?.textContent === 'Name')`);
  await connection.fill('Name', 'Mail Desk');
  await connection.click({ tag: 'button', name: 'Save' });
  await connection.until(toast('Settings Saved'));
  await connection.screenshot('webmail-settings');
  await connection.click({ tag: 'button', name: 'Close' });
  await connection.until(`document.querySelector('[role=dialog]') === null`);
}

async function sizes(connection) {
  for (const theme of ['light', 'dark']) {
    await connection.read(`localStorage.setItem('theme', '${theme}')`);
    await connection.call('Page.reload');
    await connection.until(`${ROWS}.length > 0`);
    for (const [width, height] of [[390, 844], [834, 1112], [1280, 900]]) {
      await connection.call('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: width < 600 });
      await connection.read(`history.pushState(null, '', '/'); dispatchEvent(new PopStateEvent('popstate'))`);
      await connection.until(`${ROWS}.length > 0`);
      const shown = await connection.read(`({ overflow: document.documentElement.scrollWidth - innerWidth, sidebar: getComputedStyle(document.querySelector('.wm-sidebar')).display, reader: getComputedStyle(document.querySelector('.wm-reader')).display })`);
      assert.ok(shown.overflow <= 0, `No sideways scroll at ${width}: ${JSON.stringify(shown)}`);
      assert.equal(shown.sidebar, width >= 900 ? 'block' : 'none');
      assert.equal(shown.reader, width >= 700 ? 'block' : 'none', `One pane at a time on a phone (${width})`);
      await connection.screenshot(`webmail-list-${width}-${theme}`);
      await open(connection, 'Lunch on Friday?');
      if (width < 700) {
        assert.equal(await connection.read(`getComputedStyle(document.querySelector('.wm-list')).display`), 'none');
        await connection.click({ tag: 'button', name: 'Back' });
        await connection.until(`getComputedStyle(document.querySelector('.wm-list')).display !== 'none'`);
        await open(connection, 'Lunch on Friday?');
      }
      await connection.screenshot(`webmail-reader-${width}-${theme}`);
    }
  }
  await connection.read(`localStorage.removeItem('theme')`);
  await connection.call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });
}

/** Runs every webmail check; `violations` collects the run's Content-Security-Policy reports. */
export async function webmailFlows(connection, fixture, violations) {
  const webmail = fixture.webmail;
  await connection.call('DOM.enable');
  await connection.call('Emulation.setDeviceMetricsOverride', { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });
  violations.length = 0;
  await signIn(connection, webmail);
  await layout(connection);
  await htmlMail(connection, webmail.newsletter);
  await replyAndConversation(connection);
  await filesLabelsSearchAndPaging(connection);
  await draftsUploadsAndLiveUpdates(connection, webmail);
  await unreadAndBulkLabels(connection);
  await collapsedFolders(connection);
  await settings(connection);
  await sizes(connection);
  await connection.click({ tag: 'button', name: 'Sign Out' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Sign In'`);
  // Only the mail's own remote pixel may be refused (that is the frame's policy at work).
  const unexpected = violations.filter(text => !text.includes('tracker.example'));
  assert.deepEqual(unexpected, [], 'No Content-Security-Policy violations outside the mail frame');
}
