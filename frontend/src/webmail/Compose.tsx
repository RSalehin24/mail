import { useEffect, useRef, useState } from 'react';
import { change, get, upload, type Attachment, type Settings } from './api';
import { fileSize, parseAddresses } from './people';
import { Alert, Button, Field, IconButton } from '../kit';
import { Dialog } from '../overlays';
import { Icon } from '../icons';

/** What a compose window starts from. */
export interface Draft {
  to?: string; cc?: string; bcc?: string; subject?: string;
  /** The exact text of a saved draft (its signature is already in it). */
  text?: string;
  /** The answered or forwarded original, placed below the signature. */
  quote?: string;
  in_reply_to?: number;
  forward?: number; forwardFiles?: Attachment[];
  draft?: number; draftFiles?: Attachment[];
  /** A reply: leave the user's own address out. */
  excludeSelf?: boolean;
  /** Who a reply goes to when only the user is left (a reply to their own sent mail). */
  fallbackTo?: string;
}

interface Upload { key: number; name: string; size: number; id: number | null }

export function Compose({ seed, onClose, onDone }: { seed: Draft; onClose: () => void; onDone: (text: string) => void }) {
  const [to, setTo] = useState(seed.to ?? '');
  const [cc, setCc] = useState(seed.cc ?? '');
  const [bcc, setBcc] = useState(seed.bcc ?? '');
  const [copies, setCopies] = useState(!!(seed.cc || seed.bcc));
  const [subject, setSubject] = useState(seed.subject ?? '');
  const [text, setText] = useState(seed.text ?? '');
  const [kept, setKept] = useState<Attachment[]>(seed.draftFiles ?? []);
  const [uploads, setUploads] = useState<Upload[]>([]);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  useStartingText(seed, { setText, setTo, setCc });

  async function attach(files: FileList | null) {
    for (const file of [...(files ?? [])]) {
      const key = Date.now() + Math.random();
      setUploads(current => [...current, { key, name: file.name, size: file.size, id: null }]);
      try {
        const id = await upload(file);
        setUploads(current => current.map(entry => (entry.key === key ? { ...entry, id } : entry)));
      } catch (failure) {
        setUploads(current => current.filter(entry => entry.key !== key));
        setError((failure as Error).message);
      }
    }
  }
  function body() {
    return {
      to: parseAddresses(to), cc: parseAddresses(cc), bcc: parseAddresses(bcc), subject, text,
      in_reply_to: seed.in_reply_to, forward: seed.forward, draft: seed.draft,
      draft_attachments: kept.map(file => file.index),
      attachments: uploads.flatMap(entry => (entry.id === null ? [] : [entry.id])),
    };
  }
  async function submit(path: '/send' | '/drafts', done: string) {
    setBusy(true); setError('');
    try { await change(path, body()); onDone(done); }
    catch (failure) { setError((failure as Error).message); }
    finally { setBusy(false); }
  }
  const uploading = uploads.some(entry => entry.id === null);
  const title = seed.draft ? 'Edit Draft' : seed.in_reply_to ? 'Reply' : seed.forward ? 'Forward' : 'New Message';
  return <Dialog title={title} size="wide" onClose={busy ? undefined : onClose}
    actions={<>
      <Button onClick={onClose} disabled={busy}>Discard</Button>
      <Button icon="DraftsOutlined" disabled={busy || uploading} onClick={() => { void submit('/drafts', 'Draft Saved'); }}>Save Draft</Button>
      <Button kind="primary" icon="SendRounded" disabled={busy || uploading} onClick={() => { void submit('/send', 'Sent'); }}>{busy ? 'Sending…' : 'Send'}</Button>
    </>}>
    <form className="stack wm-compose" onSubmit={event => { event.preventDefault(); void submit('/send', 'Sent'); }}>
      {error && <Alert tone="error">{error}</Alert>}
      <Field label="To" value={to} onChange={setTo} autoComplete="email" autoFocus={!seed.to}
        end={!copies && <Button kind="quiet" small onClick={() => setCopies(true)}>Cc Bcc</Button>}/>
      {copies && <><Field label="Cc" value={cc} onChange={setCc} autoComplete="email"/><Field label="Bcc" value={bcc} onChange={setBcc} autoComplete="email"/></>}
      <Field label="Subject" value={subject} onChange={setSubject} maxLength={998}/>
      <Field label="Message" value={text} onChange={setText} multiline={12}/>
      <div className="row">
        <input ref={picker} type="file" multiple hidden onChange={event => { void attach(event.target.files); event.target.value = ''; }}/>
        <Button small icon="AttachFileRounded" onClick={() => picker.current?.click()}>Attach</Button>
        {seed.forwardFiles?.map(file => <FileChip key={`f${file.index}`} name={file.name} size={file.size}/>)}
        {kept.map(file => <FileChip key={`d${file.index}`} name={file.name} size={file.size}
          onRemove={() => setKept(current => current.filter(entry => entry.index !== file.index))}/>)}
        {uploads.map(entry => <FileChip key={entry.key} name={entry.name} size={entry.size} busy={entry.id === null}
          onRemove={() => setUploads(current => current.filter(other => other.key !== entry.key))}/>)}
      </div>
    </form>
  </Dialog>;
}

function FileChip({ name, size, busy, onRemove }: { name: string; size: number; busy?: boolean; onRemove?: () => void }) {
  return <span className="chip wm-file keep-case" aria-busy={busy || undefined}>
    <Icon name="AttachFileRounded" size={16}/>{name}<span className="muted number">{fileSize(size)}</span>
    {busy && <span className="spinner" role="img" aria-label="Uploading"/>}
    {onRemove && !busy && <IconButton small label={`Remove ${name}`} icon="CloseRounded" onClick={onRemove}/>}
  </span>;
}

/** A new message, reply or forward starts with the signature (and the quoted original below it). */
/** A reply's To and Cc without the user and without anyone twice. */
export function replyAddresses(seed: Draft, self: string): { to: string; cc: string } {
  const seen = new Set([self.toLowerCase()]);
  const keep = (list: string | undefined) => parseAddresses(list ?? '').filter(address => {
    const key = address.toLowerCase();
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
  const to = keep(seed.to);
  const fallback = to.length ? [] : keep(seed.fallbackTo);
  return { to: [...to, ...fallback].join(', '), cc: keep(seed.cc).join(', ') };
}

type Setter = (update: (current: string) => string) => void;

function useStartingText(seed: Draft, set: { setText: Setter; setTo: Setter; setCc: Setter }) {
  const { setText, setTo, setCc } = set;
  useEffect(() => {
    if (seed.text !== undefined) return;
    let current = true;
    get<Settings>('/settings').then(settings => {
      if (!current) return;
      const signature = settings.signature ? `-- \n${settings.signature}` : '';
      const starting = ['', signature, seed.quote ?? ''].filter((part, index) => index === 0 || part).join('\n\n');
      // What the user typed meanwhile stays.
      setText(typed => typed || starting);
      if (seed.excludeSelf) {
        const { to, cc } = replyAddresses(seed, settings.address);
        setTo(typed => (typed === (seed.to ?? '') ? to : typed));
        setCc(typed => (typed === (seed.cc ?? '') ? cc : typed));
      }
    }).catch(() => { if (current) setText(typed => typed || (seed.quote ? `\n\n${seed.quote}` : '')); });
    return () => { current = false; };
  }, [seed, setText, setTo, setCc]);
}
