import { formatAge, formatDate } from './format';
import { EmptyState, LoadingState } from './PageState';
import { PageHeader, StatusDot } from './ui';
import { PaginationControls } from './PaginationControls';
import { useCallback, useEffect, useState } from 'react';
import { api, cached, type Authorize, type Diagnostics, type Mailbox, type Notify } from './api';
import { PasswordDialog } from './MailboxDialogs';
import { RecoveryAction } from './RecoveryActions';
import { sendingState } from './sendingState';
import { SenderVerification } from './SenderVerification';
import { navigate, mailboxPath } from './navigation';
import { Icon } from './icons';
import { Alert, Button, Field, IconButton } from './kit';
import { MenuButton } from './overlays';
import { inDomain, useDomainScope } from './domainScope';

type SendingFilter = 'all' | 'verified' | 'awaiting' | 'untested';
const FILTERS: { key: SendingFilter; label: string; matches: (readiness: string) => boolean }[] = [
  { key: 'all', label: 'All', matches: () => true },
  { key: 'verified', label: 'Verified', matches: readiness => readiness === 'confirmed' },
  { key: 'awaiting', label: 'Awaiting', matches: readiness => readiness === 'awaiting receipt' },
  { key: 'untested', label: 'Not Verified', matches: readiness => readiness !== 'confirmed' && readiness !== 'awaiting receipt' },
];

export function Dashboard({ authorize, notify }: { authorize: Authorize; notify: Notify }) {
  const [loaded, setMailboxes] = useState<Mailbox[]>(() => cached<Mailbox[]>('/accounts') ?? []);
  const { domain } = useDomainScope();
  const mailboxes = loaded.filter(mailbox => inDomain(mailbox.email, domain));
  const [diagnostics, setDiagnostics] = useState<Diagnostics | null>(() => cached<Diagnostics>('/diagnostics') ?? null);
  const [loading, setLoading] = useState(!cached('/accounts'));
  const [error, setError] = useState('');
  const [search, setSearch] = useState('');
  const [page, setPage] = useState(0);
  const [rowsPerPage, setRowsPerPage] = useState(10);
  const [reverse, setReverse] = useState(false);
  const [selected, setSelected] = useState<string[]>([]);
  const [verification, setVerification] = useState<string[] | null>(null);
  const [dialog, setDialog] = useState<{ mode: 'create' | 'reset' | 'delete'; mailbox?: Mailbox } | null>(null);
  const [filter, setFilter] = useState<SendingFilter>('all');
  const load = useCallback(async () => {
    try {
      const accounts = await api<Mailbox[]>('/accounts');
      setMailboxes(accounts); setError('');
    } catch (failure) { setError((failure as Error).message); }
    finally { setLoading(false); }
  }, []);
  useEffect(() => { void api<Diagnostics>('/diagnostics').then(setDiagnostics).catch(() => {}); void load(); const timer = setInterval(() => { void load(); }, 15000); return () => clearInterval(timer); }, [load]);
  const activeFilter = FILTERS.find(option => option.key === filter) ?? FILTERS[0];
  const filtered = mailboxes.filter(mailbox => activeFilter.matches(mailbox.outbound_readiness)).filter(mailbox => `${mailbox.email} ${mailbox.display_name} ${mailbox.notes}`.toLowerCase().includes(search.toLowerCase()))
    .sort((a, b) => ((b.created ?? 0) - (a.created ?? 0)) * (reverse ? -1 : 1) || a.email.localeCompare(b.email));
  const currentPage = Math.min(page, Math.max(0, Math.ceil(filtered.length / rowsPerPage) - 1));
  const rows = filtered.slice(currentPage * rowsPerPage, (currentPage + 1) * rowsPerPage);
  const common = { authorize, notify, onClose: () => setDialog(null), onChanged: () => { void load(); } };
  const pending = mailboxes.filter(mailbox => mailbox.sender_tests?.some(test => test.accepted && !test.confirmed));
  function toggle(email: string) { setSelected(current => current.includes(email) ? current.filter(value => value !== email) : [...current, email]); }
  function selectVisible(checked: boolean) {
    setSelected(current => checked ? [...new Set([...current, ...rows.map(mailbox => mailbox.email)])] : current.filter(email => !rows.some(mailbox => mailbox.email === email)));
  }
  function creationDate(mailbox: Mailbox) {
    return mailbox.created ? formatDate(mailbox.created) : 'Unavailable';
  }
  function sending(mailbox: Mailbox) {
    const state = sendingState(mailbox.outbound_readiness);
    return <button type="button" className={`chip tone-${state.color} sending-chip`} onClick={() => setVerification([mailbox.email])}>{state.label}</button>;
  }
  function rowActions(mailbox: Mailbox) {
    return <MenuButton label={`Actions for ${mailbox.email}`} items={[
      { label: 'Open mailbox', icon: 'EditOutlined', onSelect: () => navigate(mailboxPath(mailbox.email)) },
      { label: 'Mailbox settings', icon: 'SettingsOutlined', onSelect: () => navigate(mailboxPath(mailbox.email, 'connections')) },
      { label: 'Change password', icon: 'KeyOutlined', onSelect: () => setDialog({ mode: 'reset', mailbox }) },
      { label: 'Delete mailbox', icon: 'DeleteOutlined', danger: true, onSelect: () => setDialog({ mode: 'delete', mailbox }) },
    ]}/>;
  }
  function link(mailbox: Mailbox, className: string) {
    return <a href={mailboxPath(mailbox.email)} className={className} onClick={event => { event.preventDefault(); navigate(mailboxPath(mailbox.email)); }}>{mailbox.email}</a>;
  }
  function select(mailbox: Mailbox) {
    return <input type="checkbox" className="row-check" checked={selected.includes(mailbox.email)} onChange={() => toggle(mailbox.email)} aria-label={`Select ${mailbox.email}`}/>;
  }
  const inbox = (mailbox: Mailbox) => <StatusDot tone={mailbox.status === 'ready' ? 'success' : 'warning'} label={mailbox.status === 'ready' ? 'Ready' : 'Needs review'}/>;
  const allVisible = rows.length > 0 && rows.every(mailbox => selected.includes(mailbox.email));
  const someVisible = rows.some(mailbox => selected.includes(mailbox.email));
  return <>
    <PageHeader title="Mailboxes" titleHint={diagnostics?.host.summary ? `Last checked ${formatAge(diagnostics.host.summary.observed_at)}` : 'Waiting for server status'} action={<Button kind="primary" icon="AddRounded" onClick={() => setDialog({ mode: 'create' })}>New mailbox</Button>}/>
    <div className="stack">
      {error && <Alert tone="warning">{error} Earlier results may be out of date.</Alert>}
      {!!diagnostics?.host.unresolved?.length && <Alert tone="warning">A mailbox operation needs review before further changes.</Alert>}
      {pending.length > 0 && <Alert action={<Button small onClick={() => setVerification(pending.map(mailbox => mailbox.email))}>Review receipts</Button>}>Test emails are waiting for confirmation for {pending.length} {pending.length === 1 ? 'mailbox' : 'mailboxes'}.</Alert>}
      <div className="panel flush mailbox-surface">
        {loading && <div style={{ padding: 24 }}><LoadingState label="Loading mailboxes"/></div>}
        <div className="table-toolbar">
          <div className="row" role="group" aria-label="Filter by sending state">{FILTERS.map(option => {
            const count = mailboxes.filter(mailbox => option.matches(mailbox.outbound_readiness)).length;
            return (option.key === 'all' || count > 0 || filter === option.key) && <button key={option.key} type="button" className={filter === option.key ? 'chip filter-chip tone-success solid' : 'chip filter-chip'}
              aria-pressed={filter === option.key} onClick={() => { setFilter(option.key); setPage(0); }}>{`${option.label} ${count}`}</button>;
          })}</div>
          <div className="row nowrap">
            <Field label="Search mailboxes" placeholder="Search name or address" value={search} className="search-field" onChange={value => { setSearch(value); setPage(0); }} end={<Icon name="SearchRounded" size={18}/>}/>
            <IconButton label="Refresh accounts" hint="Refresh mailboxes" icon="RefreshRounded" onClick={() => { void load(); }} style={{ alignSelf: 'flex-end' }}/>
          </div>
        </div>
        {selected.length > 0 && <div className="selection-toolbar">
          <span style={{ fontWeight: 500 }}>{selected.length} selected</span>
          <Button small icon="SendOutlined" onClick={() => setVerification(selected)}>Verify selected senders</Button>
          <Button small kind="quiet" onClick={() => setSelected([])}>Clear selection</Button>
        </div>}
        <hr className="divider"/>
        <div className="desktop-table table-wrap"><table className="data-table mailbox-table" aria-label="Mailboxes"><thead><tr>
          <th style={{ width: 48 }}><input type="checkbox" className="row-check" checked={allVisible} ref={element => { if (element) element.indeterminate = someVisible && !allVisible; }} aria-label="Select visible mailboxes" onChange={event => selectVisible(event.target.checked)}/></th>
          <th>Mailbox</th>
          <th aria-sort={reverse ? 'ascending' : 'descending'}><button type="button" className="btn quiet small column-sort" style={{ color: 'inherit' }} aria-label={reverse ? 'Creation Date, oldest first. Sort newest first' : 'Creation Date, newest first. Sort oldest first'} onClick={() => { setReverse(!reverse); setPage(0); }}>Creation Date<Icon name="ArrowDownwardRounded" size={14} className={reverse ? 'flip' : undefined}/></button></th>
          <th>Inbox</th><th>Sending</th><th style={{ width: 88 }}>Actions</th>
        </tr></thead><tbody>{rows.map(mailbox => <tr key={mailbox.email} aria-selected={selected.includes(mailbox.email)}>
          <td>{select(mailbox)}</td>
          <td><div style={{ minWidth: 0 }}>{link(mailbox, 'name-link')}{(mailbox.display_name || mailbox.notes) && <span className="small muted" style={{ display: 'block' }}>{[mailbox.display_name, mailbox.notes].filter(Boolean).join(' · ')}</span>}</div></td>
          <td style={{ whiteSpace: 'nowrap' }}><time dateTime={mailbox.created ? new Date(mailbox.created * 1000).toISOString() : undefined}>{creationDate(mailbox)}</time></td>
          <td>{inbox(mailbox)}</td><td>{sending(mailbox)}</td><td>{rowActions(mailbox)}</td>
        </tr>)}</tbody></table></div>
        <div className="mailbox-cards">{rows.map(mailbox => <div className="card-row" key={mailbox.email}>
          <div className="row nowrap">
            {select(mailbox)}
            <div className="grow">{link(mailbox, 'name-link')}{mailbox.display_name && <span className="small muted" style={{ display: 'block' }}>{mailbox.display_name}</span>}</div>
            {rowActions(mailbox)}
          </div>
          <div className="row" style={{ marginTop: 8, paddingLeft: 28, ['--gap' as string]: '12px' }}>{inbox(mailbox)}{sending(mailbox)}<span className="small muted">{creationDate(mailbox)}</span></div>
        </div>)}</div>
        {!loading && !error && !filtered.length && <EmptyState title={search || domain ? 'No matching mailboxes' : 'No mailboxes'}/>}
        <PaginationControls count={filtered.length} page={currentPage} size={rowsPerPage} onPage={setPage} onSize={value => { setRowsPerPage(value); setPage(0); }}/>
      </div>
    </div>
    {dialog && dialog.mode !== 'delete' && <PasswordDialog {...common} mode={dialog.mode} mailbox={dialog.mailbox}/>}
    {dialog?.mode === 'delete' && dialog.mailbox && <RecoveryAction email={dialog.mailbox.email} {...common}/>}
    {verification && <SenderVerification emails={verification} mailboxes={mailboxes} authorize={authorize} notify={notify} onChanged={load} onClose={() => setVerification(null)}/>}
  </>;
}
