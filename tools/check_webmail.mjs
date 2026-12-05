// Webmail checks (R9 10.5) against the UI fixture's webmail on https://localhost:8766 (same
// sandbox, synthetic mail only): sign-in, the three panes, reading (the HTML frame is sandboxed,
// its refresh, pixel and script stay off), replies, conversations, attachments, labels, search,
// paging, drafts, uploads, live updates, settings, phone/tablet/desktop in light and dark.
import assert from 'node:assert/strict';
import { writeFile, rm } from 'node:fs/promises';
import { createHmac } from 'node:crypto';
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
    ['Unread', 'Inbox', 'Drafts', 'Sent', 'Archive', 'Spam', 'Trash']);
  assert.equal(await connection.read(`document.querySelector('.wm-sidebar .wm-count')?.textContent`), '4', 'Four unread in the Inbox');
  assert.deepEqual(await connection.read(`${subjects}.slice(0, 3)`), ['Product update: December', 'December news', 'Lunch on Friday?']);
  assert.equal(await connection.read(`document.querySelector('.wm-row').classList.contains('unread')`), true);
  assert.equal(await connection.read(`document.querySelector('.wm-paging .small')?.textContent`), '1–50 of 69');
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

/** What the message's HTML shows: the frame's own response opened as the page (the same
 * policy applies), its images read once they have loaded, then back to the message. */
async function frameImages(connection) {
  const source = await connection.read(`document.querySelector('iframe.wm-frame').src`);
  const back = await connection.read('location.href');
  await connection.call('Page.navigate', { url: source });
  await connection.until(`document.readyState === 'complete' && document.images.length > 0`);
  const images = await connection.read(`[...document.images].map(image => ({ alt: image.alt, width: image.naturalWidth }))`);
  await connection.call('Page.navigate', { url: back });
  await connection.until(`document.querySelector('iframe.wm-frame') !== null`);
  return images;
}

/** The text a reader sees in `element` (without the hidden tooltip descriptions). */
const SHOWN = `(element => { const copy = element.cloneNode(true); copy.querySelectorAll('.tooltip-anchor > .visually-hidden').forEach(hidden => hidden.remove()); return copy.textContent; })`;

// Owner request 2026-12-05: HTML and its images render; name and address of each person; empty
// Cc and Bcc hidden until Details, which shows every field; any address writes or copies.
async function htmlImagesAndHeaders(connection, webmail) {
  await open(connection, webmail.product);
  await connection.until(`document.querySelector('iframe.wm-frame') !== null`);
  const body = await connection.read(`fetch(document.querySelector('iframe.wm-frame').src).then(response => response.text())`);
  assert.ok(body.includes('src="data:image/svg+xml;base64,') && !body.includes('cid:'), 'The embedded logo is carried in the page');
  const images = await frameImages(connection);
  assert.deepEqual(images.map(image => [image.alt, image.width]), [['Acme', 120], ['Badge', 60], ['Remote photo', 0]],
    'Embedded and data images show; the remote one waits for Show Images');
  await connection.screenshot('webmail-html-images');
  assert.equal(await connection.read(`document.querySelectorAll('.wm-files li').length`), 0, 'The embedded logo is not offered again as a file');
  assert.equal(await connection.read(`${SHOWN}(document.querySelector('.wm-sender'))`), 'Acme Cloud <updates@acme.example>');
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.wm-header-line')].map(${SHOWN})`), ['Tome', 'Ccteam@rsalehin24.me']);
  await connection.click({ tag: 'button', name: 'Details' });
  await connection.until(`document.querySelector('.wm-details') !== null`);
  const details = await connection.read(`[...document.querySelectorAll('.wm-details dt')].map(term => term.textContent + '=' + ${SHOWN}(term.nextElementSibling))`);
  assert.deepEqual(details.filter(row => !row.startsWith('Date=')),
    ['From=Acme Cloud <updates@acme.example>', 'Reply-To=support@acme.example', 'To=me', 'Cc=team@rsalehin24.me', 'Bcc=', `Subject=${webmail.product}`]);
  assert.match(details.find(row => row.startsWith('Date=')), /^Date=Today \([A-Z][a-z]{2} \d{1,2}, \d{4}\), \d{1,2}:\d{2} [AP]M$/);
  await connection.screenshot('webmail-details');
  await connection.click({ tag: 'button', name: 'Hide Details' });
  // Left click writes to the address; right click copies it.
  await connection.read(`[...document.querySelectorAll('.wm-header-line .wm-email')].find(email => ${SHOWN}(email) === 'team@rsalehin24.me').click()`);
  await connection.until(`[...document.querySelectorAll('[role=dialog] input')].find(input => input.labels[0]?.textContent === 'To')?.value === 'team@rsalehin24.me'`);
  await connection.click({ tag: 'button', name: 'Discard' });
  await connection.call('Browser.grantPermissions', { permissions: ['clipboardReadWrite', 'clipboardSanitizedWrite'], origin: webmail.url });
  const target = await connection.read(`(() => { const email = document.querySelector('.wm-sender .wm-email'); email.scrollIntoView({ block: 'center' }); const box = email.getBoundingClientRect(); return { x: box.x + box.width / 2, y: box.y + box.height / 2 }; })()`);
  await connection.call('Input.dispatchMouseEvent', { type: 'mousePressed', x: target.x, y: target.y, button: 'right', clickCount: 1 });
  await connection.call('Input.dispatchMouseEvent', { type: 'mouseReleased', x: target.x, y: target.y, button: 'right', clickCount: 1 });
  await connection.until(toast('Copied updates@acme.example'));
  assert.equal(await connection.read(`navigator.clipboard.readText()`), 'updates@acme.example');
}

// Owner request 2026-12-05: hide the message list while reading (remembered).
async function hideList(connection) {
  await open(connection, 'Lunch on Friday?');
  await connection.click({ tag: 'button', name: 'Hide Message List' });
  await connection.until(`getComputedStyle(document.querySelector('.wm-list')).display === 'none' && localStorage.getItem('message-list') === 'hidden'`);
  assert.ok(await connection.read(`document.querySelector('.wm-reader').getBoundingClientRect().width > 900`), 'The message takes the width');
  await connection.screenshot('webmail-list-hidden');
  await connection.click({ tag: 'button', name: 'Show Message List' });
  await connection.until(`getComputedStyle(document.querySelector('.wm-list')).display !== 'none' && localStorage.getItem('message-list') === null`);
}

/** A key press as the user makes it. */
async function press(connection, key, code) {
  for (const type of ['keyDown', 'keyUp']) await connection.call('Input.dispatchKeyEvent', { type, key, code, windowsVirtualKeyCode: { ArrowRight: 39, ArrowLeft: 37, Escape: 27 }[key] ?? 0 });
}

// Owner request 2026-12-05: newer and older email by the ‹ › buttons and the arrow keys.
async function stepThrough(connection, webmail) {
  await folder(connection, 'Inbox');
  await open(connection, webmail.product);
  assert.equal(await connection.read(`document.querySelector('.wm-steps .small').textContent`), '1 of 69');
  await connection.read(`document.activeElement?.blur()`);
  await press(connection, 'ArrowRight', 'ArrowRight');
  await connection.until(`document.querySelector('.wm-message-subject')?.textContent === 'December news' && document.querySelector('.wm-steps .small').textContent === '2 of 69'`);
  await connection.click({ tag: 'button', name: 'Older (→)' });
  await connection.until(`document.querySelector('.wm-message-subject')?.textContent === 'Lunch on Friday?'`);
  await press(connection, 'ArrowLeft', 'ArrowLeft');
  await connection.until(`document.querySelector('.wm-message-subject')?.textContent === 'December news'`);
  await press(connection, 'Escape', 'Escape');
  await connection.until(`!location.search.includes('m=')`);
}

// Owner requests 2026-12-05 (D-263): the label dropdown on an email: This Mail or All From
// (tick and highlight on the chosen one, none at first), a line, the 5 most used labels (greyed
// until a choice is made), and search.
async function labelPicker(connection) {
  await folder(connection, 'Inbox');
  await open(connection, 'Lunch on Friday?');
  await connection.click({ tag: 'button', name: 'Label' });
  await connection.until(`document.querySelector('.wm-picker input')?.matches(':focus')`);
  const scopes = `[...document.querySelectorAll('.wm-scope')]`;
  assert.deepEqual(await connection.read(`${scopes}.map(scope => scope.textContent)`), ['This Mail', 'All From ann@example.net']);
  assert.equal(await connection.read(`${scopes}.some(scope => scope.classList.contains('selected') || scope.getAttribute('aria-checked') === 'true')`), false, 'Nothing chosen, nothing highlighted');
  assert.equal(await connection.read(`document.querySelector('.wm-picker hr') !== null`), true);
  const rows = `[...document.querySelectorAll('.wm-picker-label')]`;
  assert.ok(await connection.read(`${rows}.length > 0 && ${rows}.length <= 5 && ${rows}.every(row => row.getAttribute('aria-disabled') === 'true')`), 'Labels wait for a choice');
  const before = await connection.read(`document.querySelectorAll('.wm-message .wm-label-chip').length`);
  await connection.read(`${rows}[0].click()`);
  await new Promise(done => setTimeout(done, 300));
  assert.equal(await connection.read(`document.querySelectorAll('.wm-message .wm-label-chip').length`), before, 'A greyed label does nothing');
  assert.equal(await connection.read(`${rows}.map(row => row.textContent.slice(row.querySelector('.wm-tag').textContent.length))[0]`), 'Clients', 'The most used label first');
  await connection.screenshot('webmail-label-picker');
  await connection.click({ tag: 'button', name: 'This Mail' });
  await connection.until(`document.querySelector('.wm-scope.selected')?.textContent === 'This Mail' && document.querySelector('.wm-scope.selected .wm-tick svg') !== null`);
  await connection.read(`document.querySelector('.wm-picker input').focus()`);
  await connection.call('Input.insertText', { text: 'Friends' });
  await connection.click({ tag: 'button', name: 'Create “Friends”' });
  await connection.until(`[...document.querySelectorAll('.wm-message .wm-label-chip')].some(chip => chip.textContent.endsWith('Friends'))`);
  await connection.click({ tag: 'button', name: 'All From ann@example.net' });
  await connection.until(`document.querySelector('.wm-scope.selected')?.textContent === 'All From ann@example.net'`);
  await connection.read(`document.querySelector('.wm-picker input').focus()`);
  await connection.call('Input.insertText', { text: 'Friends' });
  await connection.until(`[...document.querySelectorAll('.wm-picker-label')].length === 1 && document.querySelector('.wm-picker-label').getAttribute('aria-checked') === 'false'`);
  await connection.read(`document.querySelector('.wm-picker-label').click()`);
  await connection.until(toast('Friends: all mail from ann@example.net'));
  await connection.until(`document.querySelector('.wm-picker-label')?.getAttribute('aria-checked') === 'true' && document.querySelector('.wm-picker-label').classList.contains('on')`);
  await connection.screenshot('webmail-label-picker-always');
  await press(connection, 'Escape', 'Escape');
  await connection.until(`document.querySelector('.wm-picker') === null`);
  await connection.read(`[...document.querySelectorAll('.wm-sidebar .wm-nav-button')].find(button => button.querySelector('.grow')?.textContent === 'Friends').click()`);
  await connection.until(`location.pathname.startsWith('/label/') && ${subjects}.includes('Weekly report 64')`);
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
  assert.ok((await connection.read(`document.querySelector('.wm-message .wm-label-chip')?.textContent`)).endsWith('Clients'));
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
    ['Unread', 'Inbox', 'Drafts', 'Sent', 'Archive', 'Spam', 'Trash', 'Clients', 'Contracts']);
  assert.equal(await connection.read(`[...document.querySelectorAll('[aria-describedby]')].some(element => element.getAttribute('aria-describedby').split(' ').some(id => document.getElementById(id)?.textContent === 'Contracts'))`), true, 'The full label name is the tooltip');
  await connection.screenshot('webmail-collapsed');
  await connection.click({ tag: 'button', name: 'Expand Folders' });
  await connection.until(`document.querySelector('.wm-sidebar').getBoundingClientRect().width === 240 && localStorage.getItem('navigation') === null`);
}

// Owner request 2026-12-05: a label takes a sender's mail automatically, including new mail.
async function labelSenders(connection, webmail) {
  await connection.click({ tag: 'button', name: 'Clients Options' });
  await connection.click({ tag: 'button', name: 'Edit' });
  await connection.until(`document.querySelector('[role=dialog] h2')?.textContent === 'Edit Label'`);
  await connection.fill('Label Mail From', webmail.address);
  await connection.click({ tag: 'button', name: 'Add' });
  await connection.until(`document.querySelector('.wm-senders')?.textContent.includes(${JSON.stringify(webmail.address)})`);
  await connection.screenshot('webmail-label-senders');
  await connection.click({ tag: 'button', name: 'Save' });
  await connection.until(`document.querySelector('[role=dialog]') === null && document.querySelector('.toast')?.textContent.startsWith('Labelled')`);
  await connection.click({ tag: 'button', name: 'Compose' });
  await connection.fill('To', webmail.address);
  await connection.fill('Subject', 'Labelled on arrival');
  await connection.click({ tag: 'button', name: 'Send' });
  await connection.until(toast('Sent'));
  await connection.read(`[...document.querySelectorAll('.wm-sidebar .wm-nav-button')].find(button => button.querySelector('.grow')?.textContent === 'Clients').click()`);
  await connection.until(`location.pathname.startsWith('/label/') && ${subjects}.includes('Labelled on arrival')`);
}

async function settings(connection) {
  await connection.click({ tag: 'button', name: 'Settings' });
  await connection.until(`[...document.querySelectorAll('[role=dialog] input')].some(input => input.labels[0]?.textContent === 'Name')`);
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.wm-settings-nav .grow')].map(item => item.textContent)`), ['Profile', 'Security', 'Mail Apps', 'Appearance']);
  await connection.fill('Name', 'Mail Desk');
  await connection.click({ tag: 'button', name: 'Save' });
  await connection.until(toast('Settings Saved'));
  await connection.screenshot('webmail-settings');
  await connection.click({ tag: 'button', name: 'Close Settings' });
  await connection.until(`document.querySelector('[role=dialog]') === null`);
}

/** The code an authenticator with base32 `secret` shows `ahead` steps from now. */
function totp(secret, ahead = 0) {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
  let bits = '';
  for (const character of secret) bits += alphabet.indexOf(character).toString(2).padStart(5, '0');
  const key = Buffer.from(bits.match(/.{8}/g).map(byte => parseInt(byte, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30000) + ahead));
  const digest = createHmac('sha1', key).update(counter).digest();
  const offset = digest[digest.length - 1] & 15;
  return String((digest.readUInt32BE(offset) & 0x7fffffff) % 1000000).padStart(6, '0');
}

async function section(connection, name) {
  await connection.read(`[...document.querySelectorAll('.wm-settings-nav .wm-nav-button')].find(button => button.querySelector('.grow').textContent === ${JSON.stringify(name)}).click()`);
  await connection.until(`document.querySelector('.wm-settings-head h3')?.textContent === ${JSON.stringify(name)}`);
}

// D-261: two-step sign-in, recovery codes, app passwords and the details mail apps connect with.
async function twoStep(connection, webmail) {
  await connection.click({ tag: 'button', name: 'Settings' });
  await section(connection, 'Mail Apps');
  await connection.until(`document.querySelector('.wm-connection') !== null`);
  assert.deepEqual(await connection.read(`[...document.querySelectorAll('.wm-connection')].map(list => [...list.querySelectorAll('dt')].map(term => term.textContent + '=' + (term.nextElementSibling.querySelector('.mono')?.textContent ?? term.nextElementSibling.textContent)).join('|'))`),
    ['Server=mail.rsalehin24.me|Port=993|Security=SSL/TLS|Username=mail@rsalehin24.me|Password=Your Mailbox Password',
      'Server=mail.rsalehin24.me|Port=587|Security=STARTTLS|Username=mail@rsalehin24.me|Password=Your Mailbox Password']);
  await connection.screenshot('webmail-mail-apps');
  await section(connection, 'Security');
  await connection.click({ tag: 'button', name: 'Turn On' });
  await connection.fill('Password', webmail.password);
  await connection.click({ tag: 'button', name: 'Continue' });
  await connection.until(`document.querySelector('.wm-offer img')?.complete && document.querySelector('.wm-offer img').naturalWidth > 0`);
  const secret = await connection.read(`document.querySelector('.wm-secret').textContent`);
  await connection.screenshot('webmail-two-step-qr');
  await connection.fill('Code From the App', totp(secret));
  await connection.click({ tag: 'button', name: 'Turn On' });
  await connection.until(`document.querySelectorAll('.wm-codes li').length === 8 && document.querySelector('.wm-block .chip')?.textContent === 'On'`);
  await connection.screenshot('webmail-recovery-codes');
  await connection.click({ tag: 'button', name: 'Done' });
  await connection.until(`document.querySelector('.wm-block .chip')?.textContent === 'On'`);
  await section(connection, 'Mail Apps');
  await connection.until(`document.body.textContent.includes('An App Password (below)')`);
  await connection.fill('App or Device', 'Phone');
  await connection.click({ tag: 'button', name: 'Create' });
  await connection.until(`/^[0-9a-f]{5}(-[0-9a-f]{5}){3}$/.test(document.querySelector('.wm-made .wm-secret')?.textContent ?? '')`);
  await connection.screenshot('webmail-app-password');
  await connection.click({ tag: 'button', name: 'Done' });
  await connection.until(`[...document.querySelectorAll('.wm-apps li')].some(item => item.textContent.includes('Phone'))`);
  await connection.click({ tag: 'button', name: 'Close Settings' });
  // Signing in now takes the code (one step on: the code used to turn it on is spent).
  await connection.click({ tag: 'button', name: 'Sign Out' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Sign In'`);
  await connection.fill('Email Address', webmail.address);
  await connection.fill('Password', webmail.password);
  await connection.click({ tag: 'button', name: 'Sign In' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Two-Step Sign-In'`);
  await connection.screenshot('webmail-sign-in-code');
  await connection.fill('Authenticator Code', '000000');
  await connection.click({ tag: 'button', name: 'Verify' });
  await connection.until(`document.querySelector('.alert')?.textContent.includes('Wrong code.')`);
  await connection.fill('Authenticator Code', totp(secret, 1));
  await connection.click({ tag: 'button', name: 'Verify' });
  await connection.until(`${ROWS}.length > 0`);
}

// D-264: the owner requires two-step sign-in; the user sets it up at sign-in, before any mail,
// and cannot turn it off.
async function requiredTwoStep(connection, webmail) {
  await connection.click({ tag: 'button', name: 'Sign Out' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Sign In'`);
  await connection.fill('Email Address', webmail.required);
  await connection.fill('Password', webmail.password);
  await connection.click({ tag: 'button', name: 'Sign In' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Set Up Two-Step Sign-In' && document.querySelector('.wm-offer img')?.naturalWidth > 0`);
  assert.equal(await connection.read(`document.querySelector('.wm-shell')`), null, 'No mail before the setup');
  await connection.screenshot('webmail-required-setup');
  const secret = await connection.read(`document.querySelector('.wm-secret').textContent`);
  await connection.fill('Code From the App', totp(secret));
  await connection.click({ tag: 'button', name: 'Turn On' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Recovery Codes' && document.querySelectorAll('.wm-codes li').length === 8`);
  await connection.click({ tag: 'button', name: 'Done' });
  await connection.until(`document.querySelector('.wm-shell') !== null`);
  assert.equal(await connection.read('location.pathname + location.search'), '/', 'A new user starts at the Inbox');
  assert.equal(await connection.read(`document.querySelector('.wm-reader .alert')`), null);
  await connection.click({ tag: 'button', name: 'Settings' });
  await section(connection, 'Security');
  await connection.until(`[...document.querySelectorAll('.wm-block .chip')].map(chip => chip.textContent).join() === 'Required,On'`);
  assert.equal(await connection.read(`[...document.querySelectorAll('[role=dialog] button')].some(button => button.textContent === 'Turn Off')`), false);
  await connection.screenshot('webmail-required-settings');
  await connection.click({ tag: 'button', name: 'Close Settings' });
  await connection.click({ tag: 'button', name: 'Sign Out' });
  await connection.until(`document.querySelector('h1')?.textContent === 'Sign In'`);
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
  await htmlImagesAndHeaders(connection, webmail);
  await hideList(connection);
  await stepThrough(connection, webmail);
  await replyAndConversation(connection);
  await filesLabelsSearchAndPaging(connection);
  await draftsUploadsAndLiveUpdates(connection, webmail);
  await unreadAndBulkLabels(connection);
  await collapsedFolders(connection);
  await labelSenders(connection, webmail);
  await labelPicker(connection);
  await settings(connection);
  await twoStep(connection, webmail);
  await sizes(connection);
  await requiredTwoStep(connection, webmail);
  // Only the mails' remote images may be refused, by the mail frame's own policy (that is the
  // policy at work); anything else is a fault.
  const unexpected = violations.filter(text => !(text.startsWith("Loading the image 'https://") && text.includes('"img-src data:"')));
  assert.deepEqual(unexpected, [], 'No Content-Security-Policy violations outside the mail frame');
}
