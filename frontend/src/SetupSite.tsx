import { useEffect, useState } from 'react';
import { api } from './api';
import { Icon } from './icons';
import { Alert, Button, Field } from './kit';

const RESTART_POLL_MILLISECONDS = 2000;
const DOMAIN = /^(?=.{4,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$/;
const LOCAL_PART = /^[a-z0-9][a-z0-9._-]{0,63}$/;
const EMAIL = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

// Setup mode (R9 10.2): the first screen of a new server, reached by its IP address. The
// one-time code comes from the install command (`mailadmin bootstrap`).
export function SetupSite() {
  const [token, setToken] = useState('');
  const [owner, setOwner] = useState('');
  const [domain, setDomain] = useState('');
  const [postmaster, setPostmaster] = useState('mail');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [restarting, setRestarting] = useState(false);
  const name = domain.trim().toLowerCase().replace(/\.$/, '');
  const ready = !!token.trim() && EMAIL.test(owner.trim()) && DOMAIN.test(name) && LOCAL_PART.test(postmaster.trim().toLowerCase());
  useEffect(() => {
    if (!restarting) return;
    // The server restarts into normal mode; once it answers without asking for setup, load the dashboard.
    const timer = window.setInterval(() => {
      void fetch('/api/status').then(response => response.json()).then((status: { setup?: string }) => {
        if (status.setup !== 'site_required') window.location.reload();
      }).catch(() => {});
    }, RESTART_POLL_MILLISECONDS);
    return () => window.clearInterval(timer);
  }, [restarting]);
  async function submit() {
    if (!ready || busy) return;
    setBusy(true); setError('');
    try {
      await api('/setup/site', { token: token.trim(), owner: owner.trim(), domain: name, postmaster: postmaster.trim().toLowerCase() });
      setRestarting(true);
    } catch (failure) { setError((failure as Error).message); }
    finally { setBusy(false); }
  }
  return <div className="auth-stage"><div className="auth-card">
    <div className="auth-icon"><Icon name="LanguageRounded" size={24}/></div>
    <h1 style={{ marginBottom: 24 }}>Set up your mail server</h1>
    {restarting ? <Alert tone="success">Saved. The server is restarting; this page continues by itself.</Alert>
      : <form className="stack" style={{ ['--gap' as string]: '20px' }} onSubmit={event => { event.preventDefault(); void submit(); }}>
        {error && <Alert tone="error">{error}</Alert>}
        <Field label="One-time setup code" type="password" autoComplete="off" value={token} onChange={setToken} hint="Shown by the install command"/>
        <Field label="Your email" type="email" autoComplete="email" value={owner} onChange={setOwner} hint="You sign in to the dashboard with it"/>
        <Field label="Domain" value={domain} onChange={setDomain} placeholder="example.com" error={!!domain && !DOMAIN.test(name)}
          hint={DOMAIN.test(name) ? `Mail at mail.${name} · dashboard at admin.mail.${name}` : 'The domain your company already owns'}/>
        <Field label="Postmaster mailbox" value={postmaster} onChange={setPostmaster} error={!LOCAL_PART.test(postmaster.trim().toLowerCase())}
          hint={DOMAIN.test(name) ? `${postmaster.trim().toLowerCase() || 'mail'}@${name} receives postmaster and abuse mail` : 'Receives postmaster and abuse mail'}/>
        <Button type="submit" kind="primary" block disabled={busy || !ready} style={{ minHeight: 44 }}>{busy ? 'Saving…' : 'Save And Continue'}</Button>
      </form>}
  </div></div>;
}
