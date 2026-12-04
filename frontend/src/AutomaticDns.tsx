import { useCallback, useEffect, useState } from 'react';
import { api, cached, type Authorize, type Notify } from './api';
import type { DnsStatus } from './domains';
import { Button, Field } from './kit';
import { navigate } from './navigation';
import { Dialog } from './overlays';
import { Section, StatusDot } from './ui';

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

// The Domains page's automatic setup: Cloudflare connected, Brevo API key saved.
export function AutomaticDns({ status, onSaved, authorize, notify }: { status: DnsStatus | null; onSaved: () => void; authorize: Authorize; notify: Notify }) {
  const [editing, setEditing] = useState(false);
  return <Section title="Automatic Setup" action={<Button onClick={() => setEditing(true)} disabled={!status}>{status?.configured ? 'Change Cloudflare Token' : 'Connect Cloudflare'}</Button>}>
    <div className="row" style={{ ['--gap' as string]: '24px' }}>
      <StatusDot tone={status?.configured ? 'success' : 'warning'} label={status?.configured ? 'Cloudflare connected' : 'Cloudflare not connected'}/>
      <StatusDot tone={status?.brevo_key_saved ? 'success' : 'warning'} label={status?.brevo_key_saved ? 'Brevo API key saved' : 'Brevo API key not saved'}/>
      {status && !status.brevo_key_saved && <Button small onClick={() => navigate('/settings?tab=outgoing')}>Add Brevo API Key</Button>}
    </div>
    {editing && <CloudflareDialog zone={status?.zone_id ?? ''} onClose={() => setEditing(false)} onSaved={() => { setEditing(false); onSaved(); notify('Cloudflare connected'); }} authorize={authorize}/>}
  </Section>;
}

function CloudflareDialog({ zone, onClose, onSaved, authorize }: { zone: string; onClose: () => void; onSaved: () => void; authorize: Authorize }) {
  const [zoneId, setZoneId] = useState(zone);
  const [token, setToken] = useState('');
  const [busy, setBusy] = useState(false);
  const validZone = ZONE_ID.test(zoneId.trim());
  function save() {
    authorize(async () => {
      setBusy(true);
      try { await api('/settings/dns', { zone_id: zoneId.trim(), token: token.trim() }, 'PUT'); setToken(''); onSaved(); }
      finally { setBusy(false); }
    });
  }
  return <Dialog title="Connect Cloudflare" titleId="cloudflare-title" onClose={busy ? undefined : onClose}
    actions={<><Button kind="quiet" disabled={busy} onClick={onClose}>Cancel</Button><Button kind="primary" disabled={busy || !validZone || !token.trim()} onClick={save}>Save</Button></>}>
    <div className="stack" style={{ ['--gap' as string]: '16px' }}>
      <Field label="Zone ID" value={zoneId} onChange={setZoneId} autoFocus error={!!zoneId && !validZone}
        hint="Cloudflare → rsalehin24.me → Overview → Zone ID"/>
      <Field label="API Token" type="password" autoComplete="new-password" value={token} onChange={setToken}
        hint="A token with Zone · DNS · Edit for rsalehin24.me only; it is never shown again"/>
    </div>
  </Dialog>;
}
