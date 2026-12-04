import { Alert, Button, Chip } from './kit';
import { AdminTable } from './AdminTable';
import { api, type Authorize, type Notify } from './api';
import { LoadingState } from './PageState';
import { usePagination } from './PaginationControls';
import { PageHeader } from './ui';
import { useForwarding, type Listing } from './useForwarding';

// Whether each mailbox's incoming mail reaches this server (direct delivery, D-200).
export function IncomingDelivery({ authorize, notify }: { authorize: Authorize; notify: Notify }) {
  const { result, accounts, busy, error, load, perform } = useForwarding(authorize, notify);
  const pages = usePagination(accounts);
  const connection = result?.connection;
  const failed = connection?.state === 'sync_failed';
  const unsettled = !connection || ['pending', 'stale', 'not_connected', 'sync_failed'].includes(connection.state);
  const unverified = accounts.filter(account => !(!unsettled && connection?.mailboxes?.[account.email]?.local_delivery_verified && connection.connected_mailboxes?.includes(account.email)));
  function verifyAll() {
    perform(async () => {
      let listing: Listing | undefined;
      for (const account of unverified) listing = await api<Listing>('/forwarding/verify-local', { email: account.email });
      return listing ?? result!;
    }, `Delivery verification check queued for ${unverified.length} ${unverified.length === 1 ? 'mailbox' : 'mailboxes'}.`);
  }
  return <>
    <PageHeader title="Incoming delivery"
      action={<div className="row"><Button disabled={busy} onClick={() => { void load(); }}>Refresh delivery</Button><Button kind="primary" disabled={busy || !result || unverified.length === 0} onClick={verifyAll}>Verify all</Button></div>}/>
    {error && <Alert tone="error" className="spaced-below" action={<Button small onClick={() => { void load(); }}>Refresh</Button>}>{error}</Alert>}
    {!result && !error && <LoadingState label="Loading incoming delivery…"/>}
    {result && <AdminTable wideFirst widths={['42%', '30%', '28%']} columns={['Mailbox', 'Local delivery', 'Actions']} empty="No mailbox delivery connections." footer={pages.controls} rows={pages.rows.map(account => {
      const verified = connection?.mailboxes?.[account.email]?.local_delivery_verified;
      const connected = !unsettled && verified && connection?.connected_mailboxes?.includes(account.email);
      return { key: account.email, cells: [<span key="mailbox" className="keep-case">{account.email}</span>,
        <Chip key="status" tone={failed ? 'error' : connected ? 'success' : 'warning'} label={failed ? 'Synchronization failed' : connected ? 'Connected' : verified ? 'Awaiting routing synchronization' : 'Verification required'}/>,
        !connected && <Button key="verify" disabled={busy || !result} aria-label={`Verify delivery for ${account.email}`} onClick={() => perform(() => api<Listing>('/forwarding/verify-local', { email: account.email }), 'Delivery verification check queued.')}>Verify delivery</Button>,
      ] };
    })}/>}
  </>;
}
