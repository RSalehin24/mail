import { useState } from 'react';
import { Alert, Button, Field } from './kit';
import { Dialog } from './overlays';
import { api, type Authorize, type Mailbox, type Notify } from './api';
import { Section } from './ui';

export function MailboxDetails({ mailbox, authorize, notify, onClose, onChanged, embedded = false }: {
  embedded?: boolean; mailbox: Mailbox; authorize: Authorize; notify: Notify; onClose: () => void; onChanged: () => void;
}) {
  const [name, setName] = useState(mailbox.display_name);
  const [notes, setNotes] = useState(mailbox.notes);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const fields = <div className="stack">
    {error && <Alert tone="error">{error}</Alert>}
    {!embedded && <Field label="Mailbox" value={mailbox.email} onChange={() => {}} disabled/>}
    <Field autoFocus={!embedded} label="Display name" placeholder="Shown only in this dashboard" value={name} onChange={setName} disabled={busy}/>
    <Field label="Notes" value={notes} multiline={2} onChange={setNotes} disabled={busy}/>
  </div>;
  const save = <Button kind="primary" disabled={busy || (name === mailbox.display_name && notes === mailbox.notes)}
      onClick={() => authorize(async () => {
        setBusy(true); setError('');
        try {
          await api(`/accounts/${encodeURIComponent(mailbox.email)}/metadata`, { display_name: name, notes }, 'PATCH');
          onChanged(); notify('Mailbox details saved'); onClose();
        } catch (failure) { setError((failure as Error).message); throw failure; }
        finally { setBusy(false); }
      })}>Save details</Button>;
  if (embedded) return <Section title="Details">{fields}<div className="row" style={{ marginTop: 16 }}>{save}</div></Section>;
  return <Dialog title="Edit mailbox details" onClose={busy ? undefined : onClose} actions={<><Button kind="quiet" onClick={onClose} disabled={busy}>Cancel</Button>{save}</>}>{fields}</Dialog>;
}
