import { formatAge, formatDate, formatDateTime } from './format';
import { useCallback, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Alert, Button, Meter } from './kit';
import { api, cached, type Diagnostics } from './api';
import { InfoList, PageHeader, StatusDot, StatusRow, type Tone } from './ui';
import { formatBytes, HistoryChart, CpuRing, MemoryRing, type ResourceSample } from './ResourceCharts';

type Host = Diagnostics['host'];
function label(value?: string) { return value ? value.replaceAll('_', ' ').replace(/^./, letter => letter.toUpperCase()) : 'Not recorded'; }
function Panel({ title, children }: { title: string; children: ReactNode }) { return <section className="panel"><h2 style={{ marginBottom: 16 }}>{title}</h2>{children}</section>; }
const RANGES = [{ seconds: 30, label: '30 seconds' }, { seconds: 60, label: '1 minute' }, { seconds: 300, label: '5 minutes' }];
function Figure({ label, value }: { label: string; value: string }) { return <div><span className="small muted">{label}</span><p className="stat-value" style={{ fontSize: '1.25rem' }}>{value}</p></div>; }
// One checked item as a list row: the state is a dot plus text, the age sits under it.
function Observation({ title, hint, value, tone, at, now, maxAge, note, children }: {
  title: string; hint: string; note?: string; value: string; tone: Tone; at?: number; now: number; maxAge?: number; children?: ReactNode;
}) {
  const age = at ? Math.max(0, now / 1000 - at) : undefined;
  const unavailable = age === undefined || (at ?? 0) > now / 1000 + 5;
  const stale = !unavailable && maxAge !== undefined && age! > maxAge;
  const meta = age === undefined ? 'Check time not recorded' : unavailable ? 'Check time is in the future' : `${stale ? 'Stale · checked' : 'Checked'} ${formatAge(at!, new Date(now))}`;
  return <StatusRow title={title} hint={hint} tone={unavailable || stale ? 'warning' : tone} status={value} meta={note ? `${note} · ${meta}` : meta} detail={children}/>;
}

export function ServerPage() {
  const [diagnostics, setDiagnostics] = useState<Diagnostics | null>(() => cached<Diagnostics>('/diagnostics') ?? null);
  const [live, setLive] = useState<Host | null>(() => cached<Host>('/telemetry') ?? null);
  const [samples, setSamples] = useState<ResourceSample[]>([]);
  const [error, setError] = useState('');
  const [checkError, setCheckError] = useState('');
  const [checking, setChecking] = useState(false);
  const [now, setNow] = useState(Date.now());
  const [seconds, setSeconds] = useState(30);
  const running = useRef(false);
  const checks = useCallback(async () => {
    if (running.current) return; running.current = true; setChecking(true);
    try { setDiagnostics(await api<Diagnostics>('/diagnostics')); setCheckError(''); }
    catch (failure) { setCheckError((failure as Error).message); }
    finally { running.current = false; setChecking(false); }
  }, []);
  useEffect(() => {
    let active = true; let timer: ReturnType<typeof setTimeout>;
    let first = true;
    async function poll() {
      const started = performance.now();
      try {
        const result = await api<Host>('/telemetry');
        if (!active) return;
        if (!result.summary) throw new Error(`Host observations unavailable: ${result.reason || 'check the helper service'}`);
        setLive(result); setError('');
        const host = result.summary;
        const cpu = host.cpu_utilization_percent;
        if (host.memory_total_bytes && host.memory_available_bytes !== undefined && host.disk_free_bytes !== undefined) {
          const sample = { time: host.observed_at, memory: 100 * (host.memory_total_bytes - host.memory_available_bytes) / host.memory_total_bytes, cpu };
          setSamples(previous => [...previous.filter(value => value.time > sample.time - 300 && value.time !== sample.time), sample].slice(-301));
        }
        if (first) { first = false; void checks(); }
      } catch (failure) { if (active) setError((failure as Error).message); }
      if (active) timer = setTimeout(() => { void poll(); }, Math.max(100, 1000 - (performance.now() - started)));
    }
    void poll(); const clock = setInterval(() => setNow(Date.now()), 1000);
    const serviceChecks = setInterval(() => { void checks(); }, 60000);
    return () => { active = false; clearTimeout(timer); clearInterval(clock); clearInterval(serviceChecks); };
  }, [checks]);
  const host = live?.summary ?? diagnostics?.host.summary;
  const stale = !host || now / 1000 - host.observed_at > 3 || host.observed_at > now / 1000 + 5;
  const backup = host?.backup, certificate = host?.certificates;
  const capacity = host?.disk_total_bytes;
  const cpu = !stale && host?.cpu_sampled_at && now / 1000 - host.cpu_sampled_at <= 3 ? host.cpu_utilization_percent : undefined;
  const memoryUsed = host?.memory_total_bytes !== undefined && host.memory_available_bytes !== undefined ? host.memory_total_bytes - host.memory_available_bytes : undefined;
  const diskLow = host?.disk_free_bytes !== undefined && host.thresholds?.disk_free_minimum_bytes !== undefined && host.disk_free_bytes < host.thresholds.disk_free_minimum_bytes;
  const certificateRows = (['maddy', 'mail-admin'] as const).map(name => {
    const consumer = certificate?.consumers?.[name];
    const expiry = consumer?.served_expiry ?? (consumer?.served_sha256 && consumer.served_sha256 === certificate?.served_sha256 ? certificate.expiry : undefined);
    return <Observation key={name} title={name === 'maddy' ? 'IMAP Certificate' : 'HTTPS Certificate'} hint={name === 'maddy' ? 'What mail apps see on port 993; renews automatically' : 'What this dashboard serves; renews automatically'}
      value={expiry ? `Expires ${formatDate(expiry)}` : 'Certificate unavailable'} tone={expiry ? 'success' : 'warning'} at={certificate?.observed_at} now={now} maxAge={600}>
      {consumer?.reason && `Check the endpoint and chain: ${consumer.reason.replaceAll('_', ' ')}`}
    </Observation>;
  });
  const backupLate = !!backup?.cutoff && host?.thresholds?.recovery_point_seconds !== undefined && now / 1000 - Date.parse(backup.cutoff) / 1000 > host.thresholds.recovery_point_seconds;
  return <div className="stack" style={{ ['--gap' as string]: '24px' }} data-testid="server-page" data-sample-count={samples.length}>
    <PageHeader title="Server"/>
    {error && <Alert tone="warning">{error}. Retrying; earlier readings stay with their times.</Alert>}
    <section className="panel" style={{ padding: 16 }}><div className="row spread" style={{ ['--gap' as string]: '16px' }}>
      <div className="grow"><InfoList items={[
        { label: 'Status', value: <StatusDot tone={!host || stale ? 'warning' : 'success'} label={!host ? 'Connecting…' : stale ? `Delayed · last reading ${formatAge(host.observed_at, new Date(now))}` : 'Live'}/> },
        { label: 'Sampling', value: 'Every second' },
      ]}/></div>
      <div className="stack" style={{ ['--gap' as string]: '4px' }}><span className="small muted" id="chart-range-label">Chart range</span>
        <div className="segmented" role="group" aria-labelledby="chart-range-label">{RANGES.map(range => <button key={range.seconds} type="button" aria-pressed={range.seconds === seconds} onClick={() => setSeconds(range.seconds)}>{range.label}</button>)}</div></div>
    </div></section>
    <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 420px), 1fr))', gap: 24 }}>
      <Panel title="CPU Usage"><CpuRing percent={cpu} cores={host?.cpu_logical_count}/><hr className="divider" style={{ margin: '24px 0' }}/><HistoryChart samples={samples} metric="cpu" seconds={seconds} now={now}/></Panel>
      <Panel title="Memory Usage">{host?.memory_total_bytes && host.memory_available_bytes !== undefined && memoryUsed !== undefined ? <MemoryRing used={memoryUsed} available={host.memory_available_bytes} total={host.memory_total_bytes}/> : <p className="muted">Waiting for memory readings…</p>}<hr className="divider" style={{ margin: '24px 0' }}/><HistoryChart samples={samples} metric="memory" seconds={seconds} now={now}/></Panel>
    </div>
    <Panel title="Disk Space"><div className="stack" style={{ ['--gap' as string]: '20px' }}>
      <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(140px, 1fr))', gap: 20 }}>
        <Figure label="Available" value={formatBytes(host?.disk_free_bytes)}/><Figure label="Used" value={formatBytes(host?.disk_used_bytes)}/>
        <Figure label="Capacity" value={formatBytes(capacity)}/><Figure label="Warning Below" value={formatBytes(host?.thresholds?.disk_free_minimum_bytes)}/>
      </div>
      {capacity && host?.disk_used_bytes !== undefined && <Meter label="Used disk capacity" value={100 * host.disk_used_bytes / capacity} tone={diskLow ? 'warning' : 'neutral'}/>}
      <div className="row spread small muted">{host?.inodes_free !== undefined && <span>{host.inodes_free.toLocaleString()} free inodes</span>}{!!host?.disk_reserved_bytes && <span>{formatBytes(host.disk_reserved_bytes)} reserved by the filesystem</span>}</div>
      {diskLow && <Alert tone="warning">Free space is below the threshold.</Alert>}
    </div></Panel>
    <div className="row spread"><h2>Service observations</h2><Button disabled={checking} onClick={() => { void checks(); }}>{checking ? 'Checking…' : 'Refresh checks'}</Button></div>
    {checkError && <Alert tone="warning">{checkError}</Alert>}
    <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 420px), 1fr))', gap: 24 }}>
      <Panel title="Services and Certificates"><div>
        <Observation title="Dashboard API" hint="This dashboard's web service" value={host && !stale ? 'Responding' : 'Awaiting response'} tone={host && !stale ? 'success' : 'warning'} at={host?.observed_at} now={now} maxAge={3}/>
        <Observation title="Mailbox Inventory" hint="Whether the mail store answered with its list of mailboxes" value={diagnostics?.host.maddy?.state === 'available' ? 'Responded' : 'Not available'} tone={diagnostics?.host.maddy?.state === 'available' ? 'success' : 'warning'} at={diagnostics?.host.maddy?.observed_at} now={now} maxAge={300}/>
        {certificateRows}
        {!certificate?.consumers && <Alert>No served certificate recorded yet.</Alert>}
      </div></Panel>
      <Panel title="Backup and Recovery"><div>
        <Observation title="Backup Integrity" hint="The newest backup was checked and can be restored" value={backup?.verified ? 'Verified' : 'Not verified'} tone={backup?.verified ? 'success' : 'warning'} note={backup?.cutoff ? `Latest backup ${formatDateTime(backup.cutoff)}` : undefined} at={backup?.availability_observed_at} now={now}/>
        <Observation title="Archive Availability" hint="Backup storage reachable on the last check" value={backup?.available ? 'Last check passed' : 'Not available'} tone={backup?.available ? 'success' : 'warning'} at={backup?.availability_observed_at} now={now} maxAge={host?.thresholds?.recovery_point_seconds ?? 300}/>
        {!backup?.verified && <Alert>No verified backup recorded yet.</Alert>}
        {backupLate && <Alert tone="warning">The latest backup is older than the limit.</Alert>}
      </div></Panel>
    </div>
    <Panel title="Monitoring"><div>
      <Observation title="Host Checks" hint="Scheduled self-checks: disk, services and certificates" value={host?.monitoring?.outcome ? label(host.monitoring.outcome) : 'No run recorded'} tone={host?.monitoring?.outcome && !/fail|error|unavailable/.test(host.monitoring.outcome) ? 'success' : 'warning'} at={host?.monitoring?.observed_at} now={now} maxAge={600}/>
      <Observation title="Independent Availability Alerts" hint="An outside monitor that alerts you if the server stops answering" value={host?.external_monitoring?.outcome === 'verification_failed' ? 'Verification unavailable' : host?.external_monitoring?.enabled === true ? 'Enabled · verified' : host?.external_monitoring?.enabled === false ? 'Disabled' : 'Not yet verified'} tone={host?.external_monitoring?.enabled === true && host.external_monitoring.outcome !== 'verification_failed' ? 'success' : host?.external_monitoring?.enabled === false ? 'neutral' : 'warning'} at={host?.external_monitoring?.observed_at} now={now} maxAge={86400}/>
    </div></Panel>
  </div>;
}
