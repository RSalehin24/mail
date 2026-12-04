import { AdminTable } from './AdminTable';
import { usePagination } from './PaginationControls';
import { LoadingState } from './PageState';
import { useCallback, useEffect, useRef, useState } from 'react';
import { Alert, Button, Checkbox, Field, SelectField, Switch } from './kit';
import { Dialog } from './overlays';
import { api, cached, type Authorize, type Notify } from './api';
import { onListedDomain, type DomainList } from './domains';

export type Retention = '7_days' | '30_days' | 'forever' | 'none';
export const retentionLabels: Record<Retention, string> = { '7_days': 'Retain for 7 days', '30_days': 'Retain for 30 days', forever: 'Keep forever', none: 'Don’t Retain' };
export interface RecoveryPolicy { schema_version: 1; revision: number; enabled: boolean; permanent_deletion_enabled: boolean; default_retention: Retention; protected: Record<string, string> }
export function useRecoveryPolicy() {
  const [policy, setPolicy] = useState<RecoveryPolicy | null>(null);
  const [error, setError] = useState('');
  const load = useCallback(async () => {
    try { const result = await api<{ policy: RecoveryPolicy }>('/recovery/policy'); setPolicy(result.policy); setError(''); }
    catch (failure) { setError((failure as Error).message); }
  }, []);
  useEffect(() => { void load(); }, [load]);
  return { policy, setPolicy, error, load };
}

export function RecoverySettings({ authorize, notify, section = 'deletion' }: { authorize: Authorize; notify: Notify; section?: 'deletion' | 'protected' }) {
  const protecting = section === 'protected';
  const { policy, setPolicy, error: loadError, load } = useRecoveryPolicy();
  const [original, setOriginal] = useState<RecoveryPolicy | null>(null);
  const [dirty, setDirty] = useState(false);
  const [acknowledged, setAcknowledged] = useState(false);
  const [email, setEmail] = useState('');
  const [reason, setReason] = useState('');
  const [editing, setEditing] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);
  const [removalAcknowledged, setRemovalAcknowledged] = useState(false);
  const form = useRef<HTMLDivElement>(null);
  const reasonInput = useRef<HTMLInputElement>(null);
  const [error, setError] = useState('');
  const [domainList, setDomainList] = useState<DomainList | null>(() => cached<DomainList>('/domains') ?? null);
  useEffect(() => { if (protecting) void api<DomainList>('/domains').then(setDomainList).catch(failure => setError((failure as Error).message)); }, [protecting]);
  const [busy, setBusy] = useState(false);
  useEffect(() => { if (policy && !original) setOriginal(policy); }, [policy, original]);
  function update(value: Partial<RecoveryPolicy>) { if (policy) { setPolicy({ ...policy, ...value }); setDirty(true); setAcknowledged(false); } }
  const protectedPages = usePagination(Object.entries(policy?.protected ?? {}).sort(([a], [b]) => a.localeCompare(b)));
  const consequential = !!(policy && original && (Object.keys(original.protected).some(address => !(address in policy.protected)) || (policy.permanent_deletion_enabled && !original.permanent_deletion_enabled) || (policy.default_retention === 'none' && original.default_retention !== 'none')));
  function savePolicy(next: RecoveryPolicy, message: string, onSaved?: () => void) {
    authorize(async () => {
      setBusy(true); setError('');
      try {
        const result = await api<{ policy: RecoveryPolicy }>('/recovery/policy', { policy: next, acknowledged: true }, 'PUT');
        setPolicy(result.policy); setOriginal(result.policy); setDirty(false); setAcknowledged(false);
        onSaved?.(); notify(message);
      } catch (failure) { setError((failure as Error).message); throw failure; }
      finally { setBusy(false); }
    });
  }
  function resetForm() { setEmail(''); setReason(''); setEditing(false); }
  function saveProtection() {
    if (!policy) return;
    const address = email.trim().toLowerCase();
    if (!domainList) { setError('Your domains could not be loaded. Reload the page and try again.'); return; }
    if (!onListedDomain(address, domainList)) { setError('Enter a mailbox address on one of your domains.'); return; }
    if (!editing && address in policy.protected) { setError('This mailbox is already protected. Use Edit reason to change it.'); return; }
    savePolicy({ ...policy, protected: { ...policy.protected, [address]: reason.trim() } }, editing ? 'Protection reason saved.' : 'Mailbox protection added.', resetForm);
  }
  const saveButton = <Button kind="primary" style={{ alignSelf: 'flex-start' }} disabled={busy || !dirty || (consequential && !acknowledged)} onClick={() => { if (policy) savePolicy(policy, 'Deletion policy saved.'); }}>Save deletion policy</Button>;
  function editReason(address: string, explanation: string) {
    setEmail(address); setReason(explanation); setEditing(true);
    form.current?.scrollIntoView({ behavior: 'smooth', block: 'center' }); reasonInput.current?.focus({ preventScroll: true });
  }
  function removeProtection() {
    if (!removing || !policy) return;
    const next = { ...policy.protected }; delete next[removing];
    savePolicy({ ...policy, protected: next }, 'Mailbox protection removed.', () => { if (email === removing) resetForm(); setRemoving(null); });
  }
  const retentionOptions = (permanentAllowed: boolean) => Object.entries(retentionLabels).map(([value, label]) => ({ value, label, disabled: value === 'none' && !permanentAllowed }));
  return <section className="panel"><div className="stack" style={{ ['--gap' as string]: '20px' }}>
    <h2>{protecting ? 'Protected Mailboxes' : 'Deletion and Recovery'}</h2>
    {(error || loadError) && <Alert tone="error" action={loadError ? <Button small onClick={() => { void load(); }}>Retry</Button> : undefined}>{error || loadError}</Alert>}
    {!policy && !loadError && <LoadingState label="Loading deletion policy…"/>}
    {policy && <>
      {!protecting && <>
        <Switch checked={policy.enabled} disabled={busy} onChange={checked => update({ enabled: checked })} label="Enable mailbox deletion"/>
        <SelectField label="Default retention" value={policy.default_retention} disabled={busy} onChange={value => update({ default_retention: value as Retention })} options={retentionOptions(policy.permanent_deletion_enabled)} className="limited"/>
        <Switch checked={policy.permanent_deletion_enabled} disabled={busy} label="Allow permanent deletion"
          onChange={checked => update({ permanent_deletion_enabled: checked, ...(!checked && policy.default_retention === 'none' ? { default_retention: '7_days' as const } : {}) })}/>
      </>}
      {protecting && <>
        <div ref={form} className="row" style={{ alignItems: 'flex-end', ['--gap' as string]: '12px' }}>
          <Field className="grow" label="Mailbox to protect" value={email} disabled={busy || editing} onChange={setEmail}/>
          <Field className="grow" inputRef={reasonInput} label="Protection reason" value={reason} disabled={busy} onChange={setReason}/>
          <Button kind="primary" disabled={busy || !email.trim() || !reason.trim() || (editing && reason.trim() === policy.protected[email])} onClick={saveProtection}>{editing ? 'Save reason' : 'Add protection'}</Button>
          {editing && <Button kind="quiet" disabled={busy} onClick={resetForm}>Cancel edit</Button>}
        </div>
        <div>
          <AdminTable columns={['Mailbox', 'Reason', 'Actions']} empty="No mailboxes are protected." rows={protectedPages.rows.map(([address, explanation]) => ({ key: address, cells: [
            <span key="mailbox" className="keep-case">{address}</span>,
            <span key="reason" className="muted" title={explanation}>{explanation}</span>,
            <div key="actions" className="row" style={{ justifyContent: 'center' }}>
              <Button small disabled={busy} onClick={() => editReason(address, explanation)}>Edit reason</Button>
              <Button small className="danger-outline" disabled={busy} aria-label={`Remove protection from ${address}`} onClick={() => { setRemoving(address); setRemovalAcknowledged(false); setError(''); }}>Remove protection</Button>
            </div>] }))} footer={protectedPages.controls}/>
        </div>
        {removing && <Dialog title="Remove mailbox protection?" titleId="remove-protection-title" onClose={busy ? undefined : () => setRemoving(null)}
          actions={<><Button kind="quiet" disabled={busy} onClick={() => setRemoving(null)}>Cancel</Button><Button kind="danger" disabled={busy || !removalAcknowledged} onClick={removeProtection}>Remove protection</Button></>}>
          <div className="stack">
            {error && <Alert tone="error">{error}</Alert>}
            <p className="keep-case" style={{ fontWeight: 500, overflowWrap: 'anywhere' }}>{removing}</p>
            <Alert tone="warning">Removes only the deletion safeguard; the mailbox and its mail stay.</Alert>
            <Checkbox checked={removalAcknowledged} disabled={busy} onChange={setRemovalAcknowledged} label="I understand the consequences of removing this protection."/>
          </div>
        </Dialog>}
      </>}
      {!protecting && consequential && <Alert tone="warning"><Checkbox checked={acknowledged} onChange={setAcknowledged} label="I understand that permanent deletion cannot be restored from a new recovery copy."/></Alert>}
      {!protecting && saveButton}
    </>}
  </div></section>;
}
