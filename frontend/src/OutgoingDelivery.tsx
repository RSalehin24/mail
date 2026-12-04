import { useCallback, useEffect, useState } from 'react';
import { Alert, Button, Chip } from './kit';
import { AdminTable } from './AdminTable';
import { api, cached, type Authorize, type Mailbox, type Notify } from './api';
import { LoadingState } from './PageState';
import { usePagination } from './PaginationControls';
import { SenderVerification } from './SenderVerification';
import { sendingState } from './sendingState';
import { PageHeader } from './ui';
import { inDomain, useDomainScope } from './domainScope';

type Chosen = string[] | null;
// Same shape as Incoming delivery: every mailbox, its sending state, and the action that moves it forward.
export function OutgoingDelivery({ authorize, notify }: { authorize: Authorize; notify: Notify }) {
  const [loaded, setMailboxes] = useState<Mailbox[] | null>(() => cached<Mailbox[]>('/accounts') ?? null);
  const { domain } = useDomainScope();
  const mailboxes = loaded && loaded.filter(mailbox => inDomain(mailbox.email, domain));
  const [error, setError] = useState('');
  const [verifying, setVerifying] = useState<Chosen>(null);
  const load = useCallback(async () => {
    try { setMailboxes(await api<Mailbox[]>('/accounts')); setError(''); }
    catch (failure) { setError((failure as Error).message); }
  }, []);
  useEffect(() => { void load(); }, [load]);
  const pages = usePagination(mailboxes ?? []);
  const unverified = (mailboxes ?? []).filter(mailbox => mailbox.outbound_readiness !== 'confirmed').map(mailbox => mailbox.email);
  return <>
    <PageHeader title="Outgoing delivery"
      action={<div className="row"><Button onClick={() => { void load(); }}>Refresh delivery</Button><Button kind="primary" disabled={unverified.length === 0} onClick={() => setVerifying(unverified)}>Verify all</Button></div>}/>
    {error && <Alert tone="error" className="spaced-below" action={<Button small onClick={() => { void load(); }}>Retry</Button>}>{error}</Alert>}
    {!mailboxes && !error && <LoadingState label="Loading outgoing delivery"/>}
    {mailboxes && <AdminTable wideFirst widths={['42%', '30%', '28%']} columns={['Mailbox', 'Sending', 'Actions']} empty="No mailboxes." footer={pages.controls} rows={pages.rows.map(mailbox => {
      const state = sendingState(mailbox.outbound_readiness);
      return { key: mailbox.email, cells: [<span key="mailbox" className="keep-case">{mailbox.email}</span>,
        <Chip key="state" tone={state.color} label={state.label}/>,
        state.action && <Button key="action" aria-label={`${state.action} for ${mailbox.email}`} onClick={() => setVerifying([mailbox.email])}>{state.action}</Button>] };
    })}/>}
    {verifying && mailboxes && <SenderVerification emails={verifying} mailboxes={mailboxes} authorize={authorize} notify={notify} onChanged={load} onClose={() => setVerifying(null)}/>}
  </>;
}
