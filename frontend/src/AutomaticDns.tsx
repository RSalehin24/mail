import { useCallback, useEffect, useState } from 'react';
import { api, cached, type Authorize, type Notify } from './api';
import type { DnsStatus } from './domains';
import { Icon, type IconName } from './icons';
import { Alert, Button, Field } from './kit';
import { navigate } from './navigation';
import { InfoList, Section, StatusDot } from './ui';

const ZONE_ID = /^[0-9a-f]{32}$/;

// Whether new subdomains are set up automatically (7.15, D-232); reloaded after a save.
export function useDnsStatus() {
  const [status, setStatus] = useState<DnsStatus | null>(() => cached<DnsStatus>('/settings/dns') ?? null);
  const [error, setError] = useState('');
  const load = useCallback(async () => {
    try { setStatus(await api<DnsStatus>('/settings/dns')); setError(''); }
    catch (failure) { if ((failure as Error).name !== 'AbortError') setError((failure as Error).message); }
  }, []);
  useEffect(() => { void load(); }, [load]);
  return { status, error, load };
}

interface Service { icon: IconName; name: string; ready: boolean; readyLabel: string; missingLabel: string; tab: string; tabLabel: string }

// One service the automatic setup needs, shown the same way for both: its state and the
// Settings tab where it is entered.
function ServiceRow({ service }: { service: Service }) {
  return <li>
    <Icon name={service.icon} size={20} className="tone-text-neutral"/>
    <span className="automatic-service">{service.name}</span>
    <StatusDot tone={service.ready ? 'success' : 'warning'} label={service.ready ? service.readyLabel : service.missingLabel}/>
    <span className="grow"/>
    <Button small onClick={() => navigate(`/settings?tab=${service.tab}`)}>Open {service.tabLabel}</Button>
  </li>;
}

// The Domains page's automatic setup: Cloudflare for the DNS records, Brevo for sending.
export function AutomaticDns({ status }: { status: DnsStatus | null }) {
  const services: Service[] = [
    { icon: 'CloudOutlined', name: 'Cloudflare DNS', ready: !!status?.configured, readyLabel: 'Connected', missingLabel: 'Not connected', tab: 'cloudflare', tabLabel: 'Cloudflare DNS' },
    { icon: 'SendOutlined', name: 'Brevo API key', ready: !!status?.brevo_key_saved, readyLabel: 'Saved', missingLabel: 'Not saved', tab: 'outgoing', tabLabel: 'Outgoing Mail Provider' },
  ];
  return <Section title="Automatic Setup">
    <ul className="automatic-services">{services.map(service => <ServiceRow key={service.tab} service={service}/>)}</ul>
  </Section>;
}

// Settings → Cloudflare DNS: the zone and the DNS-edit token, laid out like the outgoing provider.
export function CloudflareSettings({ authorize, notify }: { authorize: Authorize; notify: Notify }) {
  const dns = useDnsStatus();
  const [zoneId, setZoneId] = useState(() => cached<DnsStatus>('/settings/dns')?.zone_id ?? '');
  const [token, setToken] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => { if (dns.status?.zone_id) setZoneId(dns.status.zone_id); }, [dns.status?.zone_id]);
  const validZone = ZONE_ID.test(zoneId.trim());
  function save() {
    authorize(async () => {
      setBusy(true);
      try { await api('/settings/dns', { zone_id: zoneId.trim(), token: token.trim() }, 'PUT'); setToken(''); await dns.load(); notify('Cloudflare token saved'); }
      finally { setBusy(false); }
    });
  }
  return <div className="stack" style={{ ['--gap' as string]: '24px' }}>
    {dns.error && <Alert tone="error" action={<Button small onClick={() => { void dns.load(); }}>Retry</Button>}>{dns.error}</Alert>}
    <section className="panel"><fieldset disabled={dns.status === null || busy} className="stack" style={{ border: 0, margin: 0, padding: 0, minWidth: 0, ['--gap' as string]: '20px' }}>
      <div className="row spread">
        <h2>Cloudflare DNS</h2>
        <StatusDot tone={dns.status?.configured ? 'success' : 'warning'} label={dns.status?.configured ? 'Connected' : 'Not connected'}/>
      </div>
      <InfoList items={[{ label: 'Zone', value: 'rsalehin24.me' }, { label: 'Permission', value: 'Zone · DNS · Edit' }, { label: 'Saved revision', value: dns.status?.revision || '—' }]}/>
      <Field label="Cloudflare zone ID" value={zoneId} onChange={setZoneId} error={!!zoneId && !validZone} hint="Cloudflare → rsalehin24.me → Overview → Zone ID"/>
      <Field label="Cloudflare API token" type="password" autoComplete="new-password" value={token} onChange={setToken} hint="Used to add and remove a subdomain's records; never shown again"/>
      <div className="row"><Button kind="primary" disabled={!validZone || !token.trim()} onClick={save}>Save Cloudflare Token</Button></div>
    </fieldset></section>
  </div>;
}
