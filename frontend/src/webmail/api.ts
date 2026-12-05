// The webmail's API client (R9 10.4 routes under /api/webmail). The session cookie is the
// webmail's own; its CSRF token is kept in memory and sent on every change.
import { ApiError, errorMessage } from '../api';

export { ApiError };

let csrfToken = '';

const messages: Record<string, string> = {
  authentication_failed: 'Wrong address or password.',
  not_found: 'This message is no longer here.',
  no_recipients: 'Add at least one recipient.',
  invalid_recipient: 'Check the recipient addresses.',
  recipient_refused: 'A recipient was refused. Check the addresses.',
  too_many_recipients: 'Too many recipients (50 at most).',
  message_too_big: 'The message is too large (25 MB at most).',
  sending_limit: 'Sending limit reached. Try again later.',
  try_later: 'Sending failed. Try again shortly.',
  uploads_too_large: 'Attachments are too large (18 MB at most).',
  body_limit_exceeded: 'This file is too large (18 MB at most).',
  label_exists: 'A label with this name exists.',
  invalid_label: 'Use letters, digits, dot, dash or underscore.',
  invalid_mailbox_password: 'Use at least 16 characters.',
  invalid_text: 'Check the name and signature.',
};

function message(code: string): string { return messages[code] ?? errorMessage(code); }

async function send<T>(path: string, init: RequestInit): Promise<T> {
  const response = await fetch(`/api/webmail${path}`, { credentials: 'same-origin', cache: 'no-store', ...init });
  let result: { error?: string; csrf?: string; request_id?: string } & Record<string, unknown>;
  try { result = await response.json(); }
  catch { throw new ApiError('invalid_server_response', response.status); }
  if (!response.ok) {
    const code = result.error ?? 'request_failed';
    if (response.status === 401 && code === 'authentication_required') window.dispatchEvent(new Event('webmail-signed-out'));
    throw new ApiError(code, response.status, result.request_id ?? '', message(code));
  }
  if (typeof result.csrf === 'string') csrfToken = result.csrf;
  return result as T;
}

/** A read. */
export function get<T>(path: string): Promise<T> { return send<T>(path, { method: 'GET' }); }

/** A change, as JSON. */
export function change<T>(path: string, body: unknown = {}, method = 'POST'): Promise<T> {
  return send<T>(path, { method, headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrfToken }, body: JSON.stringify(body) });
}

/** A file for a message being written; returns its upload id. */
export async function upload(file: File): Promise<number> {
  const query = new URLSearchParams({ name: file.name, type: file.type });
  const result = await send<{ id: number }>(`/uploads?${query}`, {
    method: 'POST', headers: { 'Content-Type': 'application/octet-stream', 'X-CSRF-Token': csrfToken }, body: file,
  });
  return result.id;
}

export function forgetSession() { csrfToken = ''; }

export interface Person { name: string | null; address: string | null }
export interface Folder { id: number; name: string; special: string | null; unread: number; total: number }
export interface Label { id: number; name: string; senders: string[]; count: number }
export interface Mailbox { folders: Folder[]; labels: Label[] }
export interface Listed {
  id: number; folder: number; from: { name: string; address: string }; subject: string; date: number;
  snippet: string; attachments: boolean; seen: boolean; starred: boolean; size: number;
}
export interface Page { total: number; items: Listed[] }
export interface Attachment { index: number; name: string; type: string; size: number; inline?: boolean }
export interface Message {
  id: number; from: Person[]; to: Person[]; cc: Person[]; bcc: Person[]; reply_to: Person[]; subject: string; date: number | null; received: number;
  message_id: string | null; text: string; has_html: boolean; attachments: Attachment[];
  seen: boolean; starred: boolean; labels: number[];
}
export interface Settings { address: string; display_name: string; signature: string }

/** Where a list comes from. */
export type Source = { kind: 'folder'; id: number } | { kind: 'label'; id: number } | { kind: 'search'; query: string } | { kind: 'unread' };

export function listPath(source: Source, offset: number, limit: number): string {
  const query = new URLSearchParams({ offset: String(offset), limit: String(limit) });
  if (source.kind === 'folder') query.set('folder', String(source.id));
  else if (source.kind === 'label') query.set('label', String(source.id));
  else if (source.kind === 'unread') query.set('unread', 'true');
  else query.set('q', source.query);
  return `/messages?${query}`;
}
