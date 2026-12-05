import { useEffect, useState } from 'react';
import { change, get, type Settings } from './api';
import { validMailboxPassword } from '../api';
import { Alert, Button, Field, Skeleton } from '../kit';
import { Dialog } from '../overlays';
import { ThemeToggle } from '../ThemeToggle';

export function SettingsDialog({ onClose, notify }: { onClose: () => void; notify: (text: string, tone?: 'success' | 'error') => void }) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [error, setError] = useState('');
  useEffect(() => { get<Settings>('/settings').then(setSettings).catch(failure => setError((failure as Error).message)); }, []);
  return <Dialog title="Settings" onClose={onClose} actions={<Button onClick={onClose}>Close</Button>}>
    <div className="stack" style={{ ['--gap' as string]: '24px' }}>
      {error && <Alert tone="error">{error}</Alert>}
      {settings ? <Profile settings={settings} notify={notify}/> : !error && <Skeleton/>}
      <hr className="divider"/>
      <Password notify={notify}/>
      <hr className="divider"/>
      <div className="row spread"><span>Theme</span><ThemeToggle/></div>
    </div>
  </Dialog>;
}

function Profile({ settings, notify }: { settings: Settings; notify: (text: string, tone?: 'success' | 'error') => void }) {
  const [name, setName] = useState(settings.display_name);
  const [signature, setSignature] = useState(settings.signature);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  async function save() {
    setBusy(true); setError('');
    try { await change('/settings', { display_name: name, signature }, 'PATCH'); notify('Settings Saved'); }
    catch (failure) { setError((failure as Error).message); }
    finally { setBusy(false); }
  }
  return <form className="stack" onSubmit={event => { event.preventDefault(); void save(); }}>
    {error && <Alert tone="error">{error}</Alert>}
    <Field label="Name" value={name} onChange={setName} autoComplete="name" maxLength={256}/>
    <Field label="Signature" value={signature} onChange={setSignature} multiline={4}/>
    <div className="row"><Button type="submit" kind="primary" disabled={busy}>Save</Button></div>
  </form>;
}

function Password({ notify }: { notify: (text: string, tone?: 'success' | 'error') => void }) {
  const [current, setCurrent] = useState('');
  const [next, setNext] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  async function save() {
    setBusy(true); setError('');
    try { await change('/password', { current, new: next }); setCurrent(''); setNext(''); notify('Password Changed'); }
    catch (failure) { setError((failure as Error).message); }
    finally { setBusy(false); }
  }
  return <form className="stack" onSubmit={event => { event.preventDefault(); void save(); }}>
    {error && <Alert tone="error">{error}</Alert>}
    <Field label="Current Password" type="password" value={current} onChange={setCurrent} autoComplete="current-password"/>
    <Field label="New Password" type="password" value={next} onChange={setNext} autoComplete="new-password"
      error={!!next && !validMailboxPassword(next)} hint="16+ characters"/>
    <div className="row"><Button type="submit" disabled={busy || !current || !validMailboxPassword(next)}>Change Password</Button></div>
  </form>;
}
