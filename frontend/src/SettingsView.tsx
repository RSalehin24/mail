import { formatDate, formatTime } from './format';
import { useEffect, useState } from 'react';
import { Alert, Button, Field, Tabs } from './kit';
import { Tooltip } from './overlays';
import { api, cached, type Authorize, type Notify, type RelaySettings } from './api';
import { SecuritySettings } from './SecuritySettings';
import { CloudflareSettings } from './AutomaticDns';
import { AdminTable } from './AdminTable';
import { InfoList, Section, StatusBadge, StatusDot } from './ui';

interface Props { authorize: Authorize; notify: Notify; onRevoked: (codes: string[]) => void }

import { useDeliveryHistory } from './DeliveryHistoryPagination';
import { navigate } from './navigation';

const RECENT_TESTS = 3;
const TABS = [{ value: 'security', label: 'Security' }, { value: 'outgoing', label: 'Outgoing mail provider' }, { value: 'cloudflare', label: 'Cloudflare DNS' }];

export function SettingsView({ authorize, notify, onRevoked }: Props) {
  const names = TABS.map(item => item.value);
  const [tab, setTab] = useState(() => { const value = new URLSearchParams(location.search).get('tab'); return value && names.includes(value) ? value : 'security'; });
  useEffect(() => { const legacy = new URLSearchParams(location.search).get('tab'); if (legacy === 'deletion' || legacy === 'protected') navigate(`/deleted?tab=${legacy === 'deletion' ? 'configure' : 'protected'}`);
    if (legacy === 'backups') navigate('/backups');
    if (legacy === 'domains') navigate('/domains'); }, []);
  function choose(value: string) { setTab(value); const url = new URL(location.href); url.searchParams.set('tab', value); history.replaceState(null, '', url); }
  return <div className="stack" style={{ ['--gap' as string]: '24px' }}>
    <h1>Settings</h1>
    <Tabs value={tab} onChange={choose} items={TABS} label="Settings tabs" prefix="settings"/>
    <div role="tabpanel" id={`settings-panel-${tab}`} aria-labelledby={`settings-${tab}`}>
      {tab === 'security' && <SecuritySettings authorize={authorize} onRevoked={onRevoked} onDeliverySettings={() => choose('outgoing')}/>}
      {tab === 'outgoing' && <OutgoingSettings authorize={authorize} notify={notify}/>}
      {tab === 'cloudflare' && <CloudflareSettings authorize={authorize} notify={notify}/>}
    </div>
  </div>;
}

function OutgoingSettings({ authorize, notify }: Pick<Props, 'authorize' | 'notify'>) {
  const [relay, setRelay] = useState<RelaySettings | null>(() => cached<RelaySettings>('/settings/relay') ?? null);
  const [username, setUsername] = useState(() => cached<RelaySettings>('/settings/relay')?.username ?? '');
  const port = 587;
  const [credential, setCredential] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [dirty, setDirty] = useState(false);
  const [error, setError] = useState('');
  const [quota, setQuota] = useState('');
  async function load() {
    try { const value = await api<RelaySettings>('/settings/relay'); setRelay(value); setUsername(value.username); }
    catch (failure) { setError((failure as Error).message); }
  }
  useEffect(() => { void load(); }, []);
  const delivery = useDeliveryHistory('mail@rsalehin24.me', JSON.stringify(relay?.tests));
  const recent = delivery.rows.slice(0, RECENT_TESTS);
  async function refreshQuota() {
    try {
      const result = await api<{ state: string; plans: { plan: string; credits: number; credits_type: string }[] }>('/settings/relay/quota');
      setQuota(result.state === 'not_configured' ? 'No API key configured' : result.plans.map(plan => `${plan.plan}: ${plan.credits} credits (${plan.credits_type})`).join(' · ') || 'Provider did not report an email credit count');
    } catch (failure) { setQuota((failure as Error).message); }
  }
  function saveRelay() {
    authorize(async () => {
      await api('/settings/relay', { host: 'smtp-relay.brevo.com', port, tls_mode: port === 587 ? 'starttls' : 'tls', username, ...(credential ? { credential } : {}), ...(apiKey ? { api_key: apiKey } : {}) });
      setCredential(''); setApiKey(''); setDirty(false); await load(); notify('Relay saved. Retest this revision before enabling email codes.');
    });
  }
  function test(mode: 'connection' | 'delivery') {
    authorize(async () => {
      if (mode === 'connection') {
        const result = await api<{ connection_ok: boolean }>('/settings/relay/test', { mode });
        notify(result.connection_ok ? 'TLS and SMTP sign-in passed; no email was sent.' : 'Relay connection or sign-in failed.');
      } else {
        const result = await api<{ smtp_accepted: boolean }>('/settings/relay/test', { mode });
        notify(result.smtp_accepted ? 'Test accepted. Confirm it below once it arrives.' : 'SMTP delivery test failed.');
      }
      await load();
    });
  }
  const edited = (setter: (value: string) => void) => (value: string) => { setter(value); setDirty(true); };
  return <div className="stack" style={{ ['--gap' as string]: '24px' }}>
    {error && <Alert tone="error" action={!relay ? <Button small onClick={() => { setError(''); void load(); }}>Retry relay settings</Button> : undefined}>{error}</Alert>}
    <section className="panel"><fieldset disabled={relay === null} className="stack" style={{ border: 0, margin: 0, padding: 0, minWidth: 0, ['--gap' as string]: '20px' }}>
      <div className="row spread">
        <h2>Outgoing mail provider</h2>
        {relay ? <StatusDot tone={relay.otp_ready ? 'success' : 'warning'} label={relay.otp_ready ? 'Administrator email delivery verified' : 'Administrator email delivery needs verification'}/> : <span className="muted small">Loading saved relay settings…</span>}
      </div>
      <InfoList items={[
        { label: 'Provider', value: 'Brevo' }, { label: 'SMTP host', value: 'smtp-relay.brevo.com' },
        { label: 'Security', value: '587 · STARTTLS' }, { label: 'Saved revision', value: relay ? relay.revision : '—' },
      ]}/>
      <Field label="Brevo SMTP login" value={username} onChange={edited(setUsername)}/>
      <Field label="Brevo SMTP key" type="password" autoComplete="new-password" value={credential} onChange={edited(setCredential)}/>
      <Field label="Brevo API key" type="password" autoComplete="new-password" value={apiKey} onChange={edited(setApiKey)} hint="Optional; lets new subdomains be set up in Brevo automatically"/>
      <div className="row">
        <Button disabled={dirty || !relay?.configured} onClick={() => { void refreshQuota(); }}>Refresh provider credits</Button><span className="muted small">{quota}</span>
      </div>
      <div className="row">
        <Button kind="primary" disabled={!dirty || !username || (!relay?.configured && !credential)} onClick={saveRelay}>Save relay</Button>
        <Button disabled={dirty || !relay?.configured} onClick={() => test('connection')}>Test connection</Button>
        <Button disabled={dirty || !relay?.configured} onClick={() => test('delivery')}>Send explicit delivery test</Button>
      </div>
    </fieldset></section>
    {delivery.error && <Alert tone="error">{delivery.error}</Alert>}
    <Section title="Delivery tests">
      <AdminTable widths={['22%', '22%', '56%']} columns={['Date', 'Time', 'Result']} empty="No tests yet." rows={recent.map(test => {
        const outcome = test.confirmed ? { tone: 'success' as const, label: 'Receipt confirmed', hint: '' } : test.accepted ? { tone: 'warning' as const, label: 'Awaiting receipt', hint: '' }
          : test.connection_ok ? { tone: 'neutral' as const, label: 'Connection only', hint: 'No email was sent.' } : { tone: 'error' as const, label: 'Failed', hint: '' };
        return { key: test.id, cells: [formatDate(test.created), formatTime(test.created),
          <div key="result" className="row" style={{ justifyContent: 'center', ['--gap' as string]: '12px' }}>
            <Tooltip title={[outcome.hint, `Test ${test.id}`].filter(Boolean).join(' ')}><span tabIndex={0} className="help" aria-label={[outcome.label, outcome.hint].filter(Boolean).join('. ')}><StatusBadge tone={outcome.tone} label={outcome.label}/></span></Tooltip>
            {!!test.accepted && !test.confirmed && test.revision === relay?.revision && <Button small onClick={() => authorize(async () => {
              await api(`/relay-tests/${test.id}/confirm`, {}); await load(); notify('Matching delivery receipt recorded');
            })}>I received this test</Button>}
          </div>] };
      })}/>
    </Section>
  </div>;
}
