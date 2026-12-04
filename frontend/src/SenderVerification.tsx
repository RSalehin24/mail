import { useRef, useState } from 'react';
import { Button, Chip } from './kit';
import { Dialog } from './overlays';
import { AdminTable } from './AdminTable';
import { sendingState } from './sendingState';
import { api, ApiError, type Authorize, type Mailbox, type Notify } from './api';


export function SenderVerification({ emails, mailboxes, authorize, notify, onClose, onChanged }: {
  emails: string[]; mailboxes: Mailbox[]; authorize: Authorize; notify: Notify; onClose: () => void; onChanged: () => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [sent, setSent] = useState<string[]>([]);
  const completedSenders = useRef(new Set<string>());
  const [currentSender, setCurrentSender] = useState('');
  function send() {
    authorize(async () => {
      setBusy(true); setErrors({});
      const failures: Record<string, string> = {};
      const completed: string[] = [];
      try {
        for (const email of emails) {
          if (completedSenders.current.has(email) || mailboxes.find(mailbox => mailbox.email === email)?.sender_tests?.some(test => test.accepted)) continue;
          setCurrentSender(email);
          try {
            const result = await api<{ smtp_accepted: boolean }>(`/accounts/${encodeURIComponent(email)}/test-sender`, {});
            if (result.smtp_accepted) { completedSenders.current.add(email); completed.push(email); setSent(current => [...current, email]); }
            else failures[email] = 'Delivery was rejected. Check this sender in Brevo, then retry.';
          } catch (failure) {
            failures[email] = (failure as Error).message;
            if (failure instanceof ApiError && ['recent_authentication_required', 'password_confirmation_required', 'authentication_required'].includes(failure.code)) throw failure;
          }
        }
        setErrors(failures); await onChanged();
        if (completed.length) notify(`${completed.length} test ${completed.length === 1 ? 'email sent' : 'emails sent'}. Confirm each matching receipt here.`);
      } finally { setCurrentSender(''); setErrors(failures); setBusy(false); }
    });
  }
  // A test can only be confirmed once it was sent, so the Actions column appears only when some row has one.
  const pendingTests = (email: string) => mailboxes.find(value => value.email === email)?.sender_tests?.filter(test => test.accepted && !test.confirmed) ?? [];
  const showActions = emails.some(email => pendingTests(email).length > 0);
  const finished = emails.every(email => sent.includes(email) || mailboxes.find(mailbox => mailbox.email === email)?.sender_tests?.some(test => test.accepted));
  const confirm = (email: string, id: string) => authorize(async () => {
    setBusy(true);
    try { await api(`/relay-tests/${id}/confirm`, {}); await onChanged(); notify(`Sending verified for ${email}`); }
    finally { setBusy(false); }
  });
  return <Dialog title="Verify outgoing email" titleId="sender-verification-title" size="wide" onClose={busy ? undefined : onClose}
    actions={<><Button kind="quiet" onClick={onClose} disabled={busy}>Done</Button>
      <Button kind="primary" onClick={send} disabled={busy || finished}>{busy ? 'Working…' : `Send ${emails.length === 1 ? 'test email' : `${emails.length} test emails`}`}</Button></>}>
    {/* Announces progress to screen readers; the visible feedback is each row's status chip. */}
    <div role="status" className="visually-hidden">{currentSender && `Sending test from ${currentSender}`}</div>
    <AdminTable wideFirst widths={showActions ? ['42%', '30%', '28%'] : ['60%', '40%']} columns={showActions ? ['Mailbox', 'Sending', 'Actions'] : ['Mailbox', 'Sending']} empty="No mailboxes." rows={emails.map(email => {
      const state = errors[email] ? { color: 'error' as const, label: 'Test failed' } : email === currentSender ? { color: 'warning' as const, label: 'Sending…' } : sendingState(mailboxes.find(value => value.email === email)?.outbound_readiness ?? '');
      const pending = pendingTests(email);
      const cells = [<span key="email" className="keep-case">{email}</span>, <div key="state" className="stack" style={{ ['--gap' as string]: '4px', alignItems: 'center' }}><Chip tone={state.color} label={state.label}/>{errors[email] && <span className="small tone-text-error">{errors[email]}</span>}</div>];
      if (showActions) cells.push(pending.length ? <div key="actions" className="stack" style={{ ['--gap' as string]: '8px' }}>{pending.map(test => <Button key={test.id} disabled={busy} onClick={() => confirm(email, test.id)}>I received this email</Button>)}</div> : <span key="actions"/>);
      return { key: email, cells };
    })}/>
  </Dialog>;
}
