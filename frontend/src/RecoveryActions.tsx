import { useState } from 'react';
import { Alert, Button, Checkbox, Field, SelectField } from './kit';
import { Dialog } from './overlays';
import { ApiError, api, type Authorize, type Notify } from './api';
import { retentionLabels, useRecoveryPolicy, type Retention } from './RecoverySettings';

export interface DeletedMailbox { id: string; email: string; display_name: string; state: string; retention: Retention; deleted_at: number; deadline: number | null; recovery_available: boolean; error?: string; phase?: string; deletion_pending?: boolean }
interface Job { request_id: string; state: string; error: string }
export function RecoveryAction({ email, authorize, notify, onClose, onChanged }: {
  email: string; authorize: Authorize; notify: Notify; onClose: () => void; onChanged: () => void;
}) {
  const { policy, error: policyError } = useRecoveryPolicy();
  const [retention, setRetention] = useState<Retention | ''>('');
  const [confirmation, setConfirmation] = useState('');
  const [acknowledged, setAcknowledged] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [identifier] = useState(() => crypto.randomUUID());
  const selectedRetention = retention || policy?.default_retention || '7_days';
  const permanent = selectedRetention === 'none';
  const protectedReason = policy?.protected[email];
  const allowed = !!policy && !protectedReason && policy.enabled && (!permanent || policy.permanent_deletion_enabled);
  const valid = confirmation === email && acknowledged;
  const needsLogin = (failure: unknown) => failure instanceof ApiError && ['recent_authentication_required', 'password_confirmation_required'].includes(failure.code);
  function remove() {
    authorize(async () => {
      setBusy(true); setError('');
      try {
        await api<Job>('/recovery/delete', { request_id: identifier, confirmation, acknowledged, email, retention: selectedRetention, permanent, policy_revision: policy!.revision });
        notify('Mailbox deleted'); onChanged(); onClose();
      } catch (failure) { if (!needsLogin(failure)) setError((failure as Error).message); throw failure; }
      finally { setBusy(false); }
    });
  }
  const kept = selectedRetention === 'forever' ? 'without an expiry date' : `for ${selectedRetention === '7_days' ? '7' : '30'} days`;
  return <Dialog title="Delete Mailbox" onClose={busy ? undefined : onClose}
    actions={<><Button kind="quiet" onClick={onClose} disabled={busy}>Cancel</Button><Button kind="danger" disabled={busy || !valid || !allowed} onClick={remove}>Delete mailbox</Button></>}>
    <div className="stack" style={{ ['--gap' as string]: '20px' }}>
      <p className="keep-case" style={{ fontWeight: 500, overflowWrap: 'anywhere' }}>{email}</p>
      {(error || policyError) && <Alert tone="error">{error || policyError}</Alert>}
      {protectedReason && <Alert tone="warning">Protected: {protectedReason}. Remove its protection first.</Alert>}
      {policy && !policy.enabled && <Alert>Mailbox deletion is turned off.</Alert>}
      <SelectField label="Recovery retention" value={selectedRetention} disabled={busy} onChange={value => setRetention(value as Retention)}
        options={Object.entries(retentionLabels).map(([value, label]) => ({ value, label, disabled: value === 'none' && !policy?.permanent_deletion_enabled }))}/>
      {permanent ? <Alert tone="warning">Cannot be undone. Older backups keep a copy until they expire.</Alert>
        : <Alert>Messages, folders, flags, name and notes are kept {kept}. Mail keeps flowing.</Alert>}
      <Field label="Type the mailbox address to confirm" value={confirmation} disabled={busy} onChange={setConfirmation}/>
      <Checkbox checked={acknowledged} disabled={busy} onChange={setAcknowledged} label="I understand the selected deletion and retention settings."/>
    </div>
  </Dialog>;
}
