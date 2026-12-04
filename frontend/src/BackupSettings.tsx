import { formatAge, formatDate, formatTime, formatDateTime } from './format';
import { LoadingState } from './PageState';
import { Icon } from './icons';
import { AdminTable } from './AdminTable';
import { useCallback, useEffect, useState } from 'react';
import { Alert, Button, Tabs } from './kit';
import { Tooltip } from './overlays';
import { api, errorMessage, cached, type Notify } from './api';
import { PaginationControls } from './PaginationControls';
import { CommandBlock, Disclosure, InfoList, PageHeader, StatusBadge, StatusDot } from './ui';

interface Snapshot { id: string; cutoff: number; observed: number; verification?: { verified_at?: number }; temporary_pin?: boolean; cleanup?: { state?: string; error?: string } }
interface Job { id: string; kind: string; snapshot: string; state: string; phase: string; created: number; updated: number; error: string; result: { cleanup?: { state?: string; error?: string } } }
interface Listing<T> { busy: boolean; items: T[]; total: number; page: number; page_size: number; observation: { observed: number; error: string } | null }
const date = formatDateTime;
// The update time alone when it is the same day as the start; the full date and time otherwise.
const sameDay = (first: number, second: number) => backupDay(first) === backupDay(second);
const label = (value: string) => value.replaceAll('_', ' ').replace(/^./, letter => letter.toUpperCase());
const backupDay = formatDate;
const backupTime = formatTime;

type View = 'overview' | 'backups' | 'logs';

export function BackupSettings({ notify }: { notify: Notify }) {
  const [view, setView] = useState<View>(() => { const value = new URLSearchParams(location.search).get('backup_view'); return value === 'logs' || value === 'backups' ? value : 'overview'; });
  function selectView(value: View) {
    setView(value); const url = new URL(location.href); url.searchParams.set('backup_view', value); history.replaceState(null, '', url);
  }
  const [page, setPage] = useState(0);
  const [size, setSize] = useState(10);
  const [operationPage, setOperationPage] = useState(0);
  const [operationSize, setOperationSize] = useState(10);
  const [snapshots, setSnapshots] = useState<Listing<Snapshot> | null>(() => cached<Listing<Snapshot>>('/backups?page=1&page_size=10') ?? null);
  const [jobs, setJobs] = useState<Listing<Job> | null>(null);
  const [error, setError] = useState('');
  const load = useCallback(async () => {
    const results = await Promise.allSettled([
      api<Listing<Snapshot>>(`/backups?page=${page + 1}&page_size=${size}`),
      api<Listing<Job>>(`/backups?kind=operations&page=${operationPage + 1}&page_size=${operationSize}`),
    ]);
    if (results[0].status === 'fulfilled') { setSnapshots(results[0].value); if (page !== results[0].value.page - 1) setPage(results[0].value.page - 1); }
    if (results[1].status === 'fulfilled') { setJobs(results[1].value); if (operationPage !== results[1].value.page - 1) setOperationPage(results[1].value.page - 1); }
    const failed = results.find(result => result.status === 'rejected');
    setError(failed?.status === 'rejected' ? (failed.reason as Error).message : '');
  }, [page, size, operationPage, operationSize]);
  useEffect(() => { void load(); }, [load]);
  const backupsLabel = snapshots?.observation ? `Last checked ${formatAge(snapshots.observation.observed)}` : 'Not checked yet';
  const copyId = (id: string) => { void navigator.clipboard.writeText(id).then(() => notify('Snapshot ID copied')).catch(() => notify('Could not copy snapshot ID')); };
  return <div className="stack" style={{ ['--gap' as string]: '24px' }}>
    <PageHeader title="Backups" titleHint={backupsLabel}/>
    <Tabs value={view} onChange={value => selectView(value as View)} label="Backup sections" prefix="backup-section"
      items={[{ value: 'overview', label: 'Overview & Config' }, { value: 'backups', label: 'Backups' }, { value: 'logs', label: 'Logs' }]}/>
    {error && <Alert tone="error" action={<Button small onClick={() => { void load(); }}>Retry loading</Button>}>{error}</Alert>}
    {view === 'overview' && <div className="stack" role="tabpanel" id="backup-section-panel-overview" aria-labelledby="backup-section-overview">
      <section className="panel" style={{ padding: 16 }}><InfoList centered items={[
        { label: 'Schedule', value: 'Daily at 3:00 AM' }, { label: 'Time zone', value: 'Asia/Dhaka' },
        { label: 'Retention', value: '7 days' }, { label: 'Encryption', value: 'Encrypted' },
      ]}/></section>
      <Disclosure title="Restore a backup">
        <CommandBlock label="Restore into an empty folder" command="sudo -u mailadmin /opt/mailadmin/current/mailadmin restore-backup --config /etc/mailadmin/config.toml --secrets /etc/mailadmin/secrets.toml --snapshot <snapshot-id> /var/lib/mailadmin-restore"/>
        <span className="small muted">Copy a snapshot ID from the <button type="button" className="btn quiet small" style={{ padding: 0, minHeight: 0 }} onClick={() => selectView('backups')}>Backups tab</button>.</span>
      </Disclosure>
    </div>}
    {view === 'backups' && <div className="stack" role="tabpanel" id="backup-section-panel-backups" aria-labelledby="backup-section-backups">
      {snapshots?.observation?.error && <Alert tone="warning">{errorMessage(snapshots.observation.error)}</Alert>}
      {!snapshots && !error && <LoadingState label="Loading backups…"/>}
      <AdminTable columns={['Date', 'Time', 'Snapshot', 'Verification']} empty="No backups recorded." rows={(snapshots?.items ?? []).map(snapshot => ({ key: snapshot.id, cells: [
        backupDay(snapshot.cutoff), backupTime(snapshot.cutoff),
        <div key="snapshot" className="row nowrap" style={{ ['--gap' as string]: '4px' }}><Tooltip title={snapshot.id}><code tabIndex={0}>{snapshot.id.length > 16 ? `${snapshot.id.slice(0, 8)}…${snapshot.id.slice(-6)}` : snapshot.id}</code></Tooltip>
          <Tooltip title="Copy snapshot ID"><button type="button" className="icon-btn small" aria-label={`Copy snapshot ${snapshot.id}`} onClick={() => copyId(snapshot.id)}><Icon name="ContentCopyRounded" size={16}/></button></Tooltip></div>,
        <div key="verification" className="stack" style={{ ['--gap' as string]: '2px', alignItems: 'center' }}><StatusDot tone={snapshot.verification?.verified_at ? 'success' : 'neutral'} label={snapshot.verification?.verified_at ? 'Verified' : 'Not verified'}/>
          {snapshot.verification?.verified_at && <span className="small muted">{date(snapshot.verification.verified_at)}</span>}
          {snapshot.temporary_pin && <span className="small muted">Temporarily pinned</span>}
          {snapshot.cleanup?.error && <span className="small tone-text-error">Cleanup: {errorMessage(snapshot.cleanup.error)}</span>}</div>,
      ] }))} footer={snapshots && <PaginationControls count={snapshots.total} page={snapshots.page - 1} size={size} onPage={setPage} onSize={value => { setSize(value); setPage(0); }}/>}/>
    </div>}
    {view === 'logs' && <div className="stack" role="tabpanel" id="backup-section-panel-logs" aria-labelledby="backup-section-logs">
      <AdminTable columns={['Date', 'Time', 'Operation', 'Status', 'Last update']} empty="No operations recorded." rows={(jobs?.items ?? []).map(job => ({ key: job.id, cells: [
        backupDay(job.created), backupTime(job.created),
        <Tooltip key="operation" title={`ID ${job.id}`}><span tabIndex={0} className="help" style={{ textTransform: 'capitalize' }}>{job.kind.replaceAll('_', ' ')}</span></Tooltip>,
        <Tooltip key="status" title={[job.error && errorMessage(job.error), job.result.cleanup?.error && `Cleanup failed: ${errorMessage(job.result.cleanup.error)}`].filter(Boolean).join(' ') || `Phase: ${label(job.phase)}`}><span tabIndex={0} className="help"><StatusBadge tone={job.state === 'complete' ? 'success' : job.state === 'failed' || job.state === 'reconciliation_required' ? 'error' : 'neutral'} label={label(job.state)}/></span></Tooltip>,
        sameDay(job.created, job.updated) ? backupTime(job.updated) : date(job.updated),
      ] }))}/>
      {jobs && <PaginationControls count={jobs.total} page={jobs.page - 1} size={operationSize} onPage={setOperationPage} onSize={value => { setOperationSize(value); setOperationPage(0); }}/>}
    </div>}
  </div>;
}
