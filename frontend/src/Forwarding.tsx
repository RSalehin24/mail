import { useState } from 'react';
import { LoadingState } from './PageState';
import { AdminTable } from './AdminTable';
import { api, errorMessage, type Authorize, type Notify } from './api';
import { usePagination } from './PaginationControls';
import { formatDateTime } from './format';
import { Alert, Button, Chip, Field, SelectField, Switch, type Tone } from './kit';
import { Dialog, MenuButton, type MenuEntry } from './overlays';
import { PageHeader, StateDot } from './ui';
import { useForwarding, type Listing, type Rule } from './useForwarding';

// Short label for the header, full explanation on hover; only a failed sync is loud enough for an alert.
const CONNECTION_STATUS: Record<string, { label: string; hint: string }> = {
  not_connected: { label: 'Forwarding not connected', hint: 'Saved rules take effect once forwarding is connected.' },
  pending: { label: 'Synchronizing', hint: 'Changes take effect after synchronization.' },
  verification_pending: { label: 'Verification pending', hint: 'Destination or local delivery verification is pending.' },
  stale: { label: 'Connection check overdue', hint: 'The forwarding connection has not been checked recently.' },
};
const SYNC_FAILED_MESSAGE = 'Synchronization failed; some changes may still be pending.';

export function Forwarding({ authorize, notify, mailbox }: { authorize: Authorize; notify: Notify; mailbox?: string }) {
  const { result, accounts, busy, error, load, perform } = useForwarding(authorize, notify);
  const [form, setForm] = useState<{ email: string; target: string; enabled: boolean; editing: boolean } | null>(null);
  const [confirm, setConfirm] = useState<{rule: Rule; mode: 'remove' | 'retry'} | null>(null);
  const pages = usePagination((result?.rules ?? []).filter(rule => !mailbox || rule.email === mailbox));
  const connection = result?.connection;
  const failed = connection?.state === 'sync_failed';
  const unsettled = !connection || ['pending', 'stale', 'not_connected', 'sync_failed'].includes(connection.state);
  const selected = result?.rules.find(rule => rule.email === mailbox);
  function openForm(rule?: Rule) {
    setForm(rule ? { email: rule.email, target: rule.destination, enabled: rule.enabled, editing: true } : { email: mailbox ?? '', target: '', enabled: true, editing: false });
  }
  function save() {
    if (!form || !result) return;
    perform(() => api<Listing>('/forwarding', { email: form.email, destination: form.target.trim(), enabled: form.enabled, revision: result.revision }, 'PUT'),
      'Forwarding rule saved.', () => setForm(null));
  }
  const dot = connection && <StateDot tone={connection.state === 'connected' ? 'success' : connection.state === 'pending' || connection.state === 'verification_pending' ? 'warning' : 'error'}
    label={connection.state === 'connected' ? 'Forwarding active' : failed ? 'Synchronization failed' : `${(CONNECTION_STATUS[connection.state] ?? CONNECTION_STATUS.not_connected).label}. ${(CONNECTION_STATUS[connection.state] ?? CONNECTION_STATUS.not_connected).hint}`}/>;
  const openButton = <Button kind="primary" disabled={busy || !result} onClick={() => openForm(selected)}>{selected ? 'Edit forwarding' : 'Add forwarding'}</Button>;
  function ruleTone(rule: Rule): Tone {
    if (!rule.enabled) return 'neutral';
    if (failed || rule.last_result?.state === 'failed') return 'error';
    return unsettled || rule.attention || !rule.synchronized || !rule.local_delivery_verified || !rule.destination_verified ? 'warning' : 'success';
  }
  function ruleLabel(rule: Rule) {
    if (!rule.enabled) return 'Disabled';
    if (failed) return 'Synchronization failed';
    if (rule.last_result?.state === 'failed') return 'Forwarding failed';
    if (connection?.state === 'stale') return 'Connection check overdue';
    if (!rule.synchronized) return 'Awaiting synchronization';
    if (!rule.local_delivery_verified) return 'Local delivery pending';
    return rule.destination_verified ? 'Connected' : 'Verify destination';
  }
  function actions(rule: Rule): MenuEntry[] {
    const toggle = () => perform(() => api<Listing>('/forwarding', { email: rule.email, destination: rule.destination, enabled: !rule.enabled, revision: result!.revision }, 'PUT'), rule.enabled ? 'Forwarding disabled.' : 'Forwarding enabled.');
    return [
      ...(!rule.destination_verified ? [{ label: rule.verification_state === 'sent' ? 'Check verification' : 'Verify destination', disabled: ['queued', 'requesting'].includes(rule.verification_state ?? ''), onSelect: () => perform(() => api<Listing>('/forwarding/verify', { email: rule.email }), 'Destination checked.') }] : []),
      { label: 'Edit', onSelect: () => openForm(rule) },
      { label: rule.enabled ? 'Disable' : 'Enable', onSelect: toggle },
      ...(rule.attention > 0 && rule.enabled ? [{ label: 'Retry failed copies', onSelect: () => setConfirm({ rule, mode: 'retry' }) }] : []),
      { label: 'Remove', danger: true, onSelect: () => setConfirm({ rule, mode: 'remove' }) },
    ];
  }
  function runConfirmed() {
    if (!confirm || !result) return;
    const action = confirm;
    perform(() => api<Listing>(`/forwarding/${action.mode}`, action.mode === 'retry' ? { email: action.rule.email, acknowledged: true } : { email: action.rule.email, revision: result.revision }),
      action.mode === 'retry' ? 'Forwarding copies queued for retry.' : 'Forwarding removed.', () => setConfirm(null));
  }
  function chooseMailbox(value: string) {
    const rule = result?.rules.find(row => row.email === value);
    setForm(current => current && { ...current, email: value, target: rule?.destination ?? '', enabled: rule?.enabled ?? true, editing: !!rule });
  }
  return <div className="stack" style={{ ['--gap' as string]: '24px' }}>
    {mailbox ? <div className="row spread"><div className="row"><h2>Forwarding</h2>{dot}</div>{openButton}</div>
      : <PageHeader title="Forwarding" badge={dot} action={openButton}/>}
    {error && <Alert tone="error" action={<Button small onClick={() => { void load(); }}>Refresh</Button>}>{error}</Alert>}
    {failed && <Alert tone="error">{SYNC_FAILED_MESSAGE}</Alert>}
    {!result && !error && <LoadingState label="Loading forwarding settings…"/>}
    <AdminTable columns={['Mailbox', 'Forward To', 'Local Copy', 'Status', 'Actions']} empty="No forwarding configured." rows={pages.rows.map(rule => ({ key: rule.email, cells: [<span key="mailbox" className="keep-case">{rule.email}</span>, <span key="target" className="keep-case">{rule.destination}</span>, 'Always kept',
      <div key="status" className="stack" style={{ ['--gap' as string]: '4px', alignItems: 'center' }}><Chip tone={ruleTone(rule)} label={ruleLabel(rule)}/>
        {rule.last_result && <span className="small">{rule.last_result.state === 'accepted' ? 'SMTP accepted' : rule.last_result.state.replaceAll('_', ' ')} · {formatDateTime(rule.last_result.updated)}</span>}
        {rule.last_result?.error && <span className="small tone-text-error">{errorMessage(rule.last_result.error)}</span>}
        {rule.pending > 0 && <span className="small">{rule.pending} queued</span>}</div>,
      busy ? <span key="actions" className="muted">…</span> : <MenuButton key="actions" label={`Actions for ${rule.email}`} items={actions(rule)}/>,
    ] }))} footer={!mailbox && pages.controls}/>
    {form && <Dialog title={form.editing ? 'Edit forwarding' : 'Add forwarding'} onClose={busy ? undefined : () => setForm(null)}
      actions={<><Button kind="quiet" disabled={busy} onClick={() => setForm(null)}>Cancel</Button><Button kind="primary" disabled={busy || !form.email || !form.target.trim()} onClick={save}>Save forwarding</Button></>}>
      <div className="stack">
        {error && <Alert tone="error">{error}</Alert>}
        <SelectField label="Mailbox" value={form.email} disabled={busy || form.editing || !!mailbox} onChange={chooseMailbox}
          options={[...(form.email ? [] : [{ value: '', label: 'Choose a mailbox' }]), ...accounts.map(account => ({ value: account.email, label: account.email }))]}/>
        <Field label="Forward to" type="email" value={form.target} disabled={busy} onChange={value => setForm(current => current && { ...current, target: value })} placeholder="recipient@example.com"/>
        <Switch label="Enable forwarding" checked={form.enabled} disabled={busy} onChange={value => setForm(current => current && { ...current, enabled: value })}/>
      </div>
    </Dialog>}
    {confirm && <Dialog title={confirm.mode === 'retry' ? 'Retry forwarding?' : 'Remove forwarding?'} onClose={busy ? undefined : () => setConfirm(null)}
      actions={<><Button kind="quiet" disabled={busy} onClick={() => setConfirm(null)}>Cancel</Button><Button kind={confirm.mode === 'retry' ? 'primary' : 'danger'} disabled={busy} onClick={runConfirmed}>{confirm.mode === 'retry' ? 'Retry copies' : 'Remove forwarding'}</Button></>}>
      <div className="stack">
        <p className="keep-case" style={{ overflowWrap: 'anywhere', fontWeight: 500 }}>{confirm.rule.email} → {confirm.rule.destination}</p>
        <p>{confirm.mode === 'retry' ? 'Copies with an uncertain outcome may already have arrived; a retry may duplicate them.' : 'Stops future copies; mailbox messages stay.'}</p>
        {error && <Alert tone="error">{error}</Alert>}
      </div>
    </Dialog>}
  </div>;
}
