import { formatDateTime } from './format';
import { AdminTable } from './AdminTable';
import { LoadingState } from './PageState';
import { PaginationControls } from './PaginationControls';
import { useCallback, useEffect, useState } from 'react';
import { Alert, Button, Chip, Tabs } from './kit';
import { CommandBlock } from './ui';
import { api, errorMessage, type Authorize, type Notify } from './api';
import { type DeletedMailbox } from './RecoveryActions';
import { RecoverySettings } from './RecoverySettings';

interface RecoveryList { mailboxes: DeletedMailbox[]; next_cursor: string | null; total: number; page: number; page_size: number }
const date = formatDateTime;
export function DeletedMailboxes({ authorize, notify, embedded = false }: { authorize: Authorize; notify: Notify; embedded?: boolean }) {
  const [tab, setTab] = useState(() => { const value = new URLSearchParams(location.search).get('tab'); return value === 'configure' || value === 'protected' ? value : 'deleted'; });
  const [result, setResult] = useState<RecoveryList | null>(null);
  const [error, setError] = useState('');
  const [page, setPage] = useState(0);
  const [size, setSize] = useState(10);
  const load = useCallback(async () => {
    try { const value = await api<RecoveryList>(`/recovery/mailboxes?page=${page + 1}&page_size=${size}`); setResult(value); if (page !== value.page - 1) setPage(value.page - 1); setError(''); }
    catch (failure) { setError((failure as Error).message); }
  }, [page, size]);
  useEffect(() => { void load(); }, [load]);
  function choose(value: string) { setTab(value); const url = new URL(location.href); url.searchParams.set('tab', value); history.replaceState(null, '', url); }
  const heading = embedded ? <h2>Deleted mailboxes</h2> : <h1>Deleted mailboxes</h1>;
  return <div className="stack" style={{ ['--gap' as string]: '24px' }}>
    <div className="row spread">{heading}<Button onClick={() => { void load(); }}>Refresh</Button></div>
    {error && <Alert tone="error">{error}</Alert>}
    {!result && !error && <LoadingState label="Loading deleted mailboxes…"/>}
    <Tabs value={tab} onChange={choose} label="Deleted mailbox sections" items={[{ value: 'deleted', label: 'Deleted' }, { value: 'protected', label: 'Protected' }, { value: 'configure', label: 'Configure' }]}/>
    {tab === 'configure' && <RecoverySettings authorize={authorize} notify={notify}/>}
    {tab === 'protected' && <RecoverySettings section="protected" authorize={authorize} notify={notify}/>}
    {tab === 'deleted' && <AdminTable columns={['Name', 'Mailbox', 'Deleted At', 'Recovery Deadline', 'Status', 'Restore (run on the VM)']} empty="No deleted mailboxes." rows={(result?.mailboxes ?? []).map(record => ({ key: record.id, cells: [
      record.display_name || '—', <span key="mailbox" className="keep-case">{record.email}</span>, date(record.deleted_at), record.deletion_pending ? 'Waiting for deletion' : record.retention === 'none' ? 'Not retained' : record.deadline ? date(record.deadline) : 'No expiry',
      <div key="status" className="stack" style={{ ['--gap' as string]: '4px', alignItems: 'center' }}><Chip label={record.state.replaceAll('_', ' ')}/>{record.error && <span className="small tone-text-error">{errorMessage(record.error)}</span>}</div>,
      record.state === 'deleted' && record.recovery_available ? <CommandBlock key="restore" label={`Restore ${record.email}`} showLabel={false} command={`sudo systemctl stop mailadmin && sudo -u mailadmin /opt/mailadmin/current/mailadmin restore-mailbox /var/lib/mailadmin ${record.id} && sudo systemctl start mailadmin`}/> : '—',
    ] }))}/>}
    {tab === 'deleted' && result && <PaginationControls count={result.total} page={result.page - 1} size={size} onPage={setPage} onSize={value => { setSize(value); setPage(0); }}/>}
  </div>;
}
