import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { change, get, type Settings } from './api';
import { validMailboxPassword } from '../api';
import { formatDate } from '../format';
import { Icon, type IconName } from '../icons';
import { Alert, Button, Field, IconButton, Skeleton } from '../kit';
import { Tooltip, useFocusTrap } from '../overlays';
import { ThemeToggle } from '../ThemeToggle';

type Notify = (text: string, tone?: 'success' | 'error') => void;
type Section = 'profile' | 'security' | 'apps' | 'appearance';

const SECTIONS: { id: Section; label: string; icon: IconName }[] = [
  { id: 'profile', label: 'Profile', icon: 'EditOutlined' },
  { id: 'security', label: 'Security', icon: 'ShieldOutlined' },
  { id: 'apps', label: 'Mail Apps', icon: 'MailOutlineRounded' },
  { id: 'appearance', label: 'Appearance', icon: 'SettingsOutlined' },
];

interface Security { two_step: boolean; required: boolean; recovery_codes_left: number; app_passwords: { id: number; name: string; created: number; last_used: number | null }[] }
interface Endpoint { protocol: string; host: string; port: number; security: string; username: string }
interface Connection { incoming: Endpoint; outgoing: Endpoint; app_passwords: boolean }

/** Settings as a page of its own over the mail: sections in a sidebar (a list, then Back, on
 * phones); Escape or Close returns to the mail exactly as it was. */
export function SettingsPage({ onClose, notify }: { onClose: () => void; notify: Notify }) {
  const [section, setSection] = useState<Section | null>(() => (matchMedia('(max-width: 699px)').matches ? null : 'profile'));
  const [security, setSecurity] = useState<Security | null>(null);
  const loadSecurity = useCallback(() => { get<Security>('/security').then(setSecurity).catch(failure => notify((failure as Error).message, 'error')); }, [notify]);
  useEffect(loadSecurity, [loadSecurity]);
  const paper = useRef<HTMLDivElement>(null);
  const trap = useFocusTrap(paper);
  useEffect(() => {
    const previous = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => { document.body.style.overflow = previous; };
  }, []);
  const current = SECTIONS.find(entry => entry.id === section);
  return createPortal(<div className="dialog wm-settings-layer" onKeyDown={event => { trap(event); if (event.key === 'Escape') { event.stopPropagation(); onClose(); } }}>
    <div className="dialog-scrim" onClick={onClose} aria-hidden/>
    <div ref={paper} className={section ? 'wm-settings open' : 'wm-settings'} role="dialog" aria-modal="true" aria-labelledby="wm-settings-title">
      <nav className="wm-settings-nav" aria-label="Settings Sections">
        <div className="row spread nowrap wm-settings-title">
          <h2 id="wm-settings-title">Settings</h2>
          <IconButton className="wm-settings-nav-close" label="Close Settings" icon="CloseRounded" onClick={onClose}/>
        </div>
        <ul>
          {SECTIONS.map(entry => <li key={entry.id}>
            <button type="button" className="wm-nav-button" aria-current={entry.id === section ? 'page' : undefined} onClick={() => setSection(entry.id)}>
              <Icon name={entry.icon}/><span className="grow">{entry.label}</span><Icon name="ChevronRightRounded" className="wm-settings-chevron"/>
            </button>
          </li>)}
        </ul>
      </nav>
      <section className="wm-settings-body" aria-label={current?.label}>
        <header className="wm-settings-head">
          <IconButton className="wm-settings-back" label="Back" icon="ArrowBackRounded" onClick={() => setSection(null)}/>
          <h3 className="grow">{current?.label}</h3>
          <IconButton label="Close Settings" icon="CloseRounded" onClick={onClose}/>
        </header>
        <div className="wm-settings-content">
          {section === 'profile' && <ProfileSection notify={notify}/>}
          {section === 'security' && <SecuritySection security={security} reload={loadSecurity} notify={notify}/>}
          {section === 'apps' && <MailAppsSection security={security} reload={loadSecurity} notify={notify}/>}
          {section === 'appearance' && <Block title="Theme"><ThemeToggle/></Block>}
        </div>
      </section>
    </div>
  </div>, document.body);
}

function Block({ title, status, children }: { title: string; status?: ReactNode; children: ReactNode }) {
  return <div className="wm-block stack">
    <div className="row spread"><h4>{title}</h4>{status}</div>
    {children}
  </div>;
}

function useAction(notify: Notify) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const run = async (work: () => Promise<void>) => {
    setBusy(true); setError('');
    try { await work(); } catch (failure) { setError((failure as Error).message); } finally { setBusy(false); }
  };
  return { busy, error, run, notify };
}

function ProfileSection({ notify }: { notify: Notify }) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [name, setName] = useState('');
  const [signature, setSignature] = useState('');
  const action = useAction(notify);
  useEffect(() => {
    get<Settings>('/settings').then(result => { setSettings(result); setName(result.display_name); setSignature(result.signature); })
      .catch(failure => notify((failure as Error).message, 'error'));
  }, [notify]);
  if (!settings) return <Skeleton/>;
  return <form className="stack" onSubmit={event => { event.preventDefault(); void action.run(async () => { await change('/settings', { display_name: name, signature }, 'PATCH'); notify('Settings Saved'); }); }}>
    {action.error && <Alert tone="error">{action.error}</Alert>}
    <Field label="Email Address" value={settings.address} onChange={() => undefined} disabled/>
    <Field label="Name" value={name} onChange={setName} autoComplete="name" maxLength={256}/>
    <Field label="Signature" value={signature} onChange={setSignature} multiline={4}/>
    <div className="row"><Button type="submit" kind="primary" disabled={action.busy}>Save</Button></div>
  </form>;
}

function SecuritySection({ security, reload, notify }: { security: Security | null; reload: () => void; notify: Notify }) {
  return <div className="stack" style={{ ['--gap' as string]: '28px' }}>
    <PasswordBlock notify={notify}/>
    {security ? <TwoStepBlock security={security} reload={reload} notify={notify}/> : <Skeleton/>}
  </div>;
}

function PasswordBlock({ notify }: { notify: Notify }) {
  const [current, setCurrent] = useState('');
  const [next, setNext] = useState('');
  const action = useAction(notify);
  return <Block title="Password">
    <form className="stack" onSubmit={event => { event.preventDefault(); void action.run(async () => {
      await change('/password', { current, new: next }); setCurrent(''); setNext(''); notify('Password Changed');
    }); }}>
      {action.error && <Alert tone="error">{action.error}</Alert>}
      <Field label="Current Password" type="password" value={current} onChange={setCurrent} autoComplete="current-password"/>
      <Field label="New Password" type="password" value={next} onChange={setNext} autoComplete="new-password"
        error={!!next && !validMailboxPassword(next)} hint="16+ characters"/>
      <div className="row"><Button type="submit" disabled={action.busy || !current || !validMailboxPassword(next)}>Change Password</Button></div>
    </form>
  </Block>;
}

type Offer = { secret: string; uri: string; qr: string };

/** Off → password → QR and first code → recovery codes shown once → On. */
function TwoStepBlock({ security, reload, notify }: { security: Security; reload: () => void; notify: Notify }) {
  const [password, setPassword] = useState('');
  const [asking, setAsking] = useState<'on' | 'off' | 'codes' | null>(null);
  const [offer, setOffer] = useState<Offer | null>(null);
  const [code, setCode] = useState('');
  const [codes, setCodes] = useState<string[]>([]);
  const action = useAction(notify);
  const status = <span className="row">
    {security.required && <Tooltip title="Your administrator requires it"><span className="chip tone-warning"><Icon name="LockOutlined" size={16}/>Required</span></Tooltip>}
    <span className={security.two_step ? 'chip tone-success' : 'chip tone-neutral'}>
      <Icon name={security.two_step ? 'CheckCircleOutlineRounded' : 'ShieldOutlined'} size={16}/>{security.two_step ? 'On' : 'Off'}
    </span>
  </span>;
  if (codes.length) {
    return <Block title="Two-Step Sign-In" status={status}>
      <RecoveryCodes codes={codes} onDone={() => { setCodes([]); reload(); }}/>
    </Block>;
  }
  if (offer) {
    return <Block title="Two-Step Sign-In" status={status}>
      <div className="wm-offer">
        <img src={offer.qr} alt="QR code for the authenticator" width={168} height={168}/>
        <div className="stack">
          <Tooltip title="Type this into the authenticator if it cannot scan"><code className="mono small wm-secret">{offer.secret}</code></Tooltip>
          <form className="stack" onSubmit={event => { event.preventDefault(); void action.run(async () => {
            const result = await change<{ recovery_codes: string[] }>('/two-step/enable', { code });
            setOffer(null); setCode(''); setCodes(result.recovery_codes); notify('Two-Step Sign-In On'); reload();
          }); }}>
            {action.error && <Alert tone="error">{action.error === 'Wrong address or password.' ? 'Wrong code.' : action.error}</Alert>}
            <Field label="Code From the App" value={code} onChange={setCode} autoComplete="one-time-code" maxLength={6} autoFocus/>
            <div className="row"><Button type="submit" kind="primary" disabled={action.busy || code.trim().length !== 6}>Turn On</Button>
              <Button onClick={() => setOffer(null)}>Cancel</Button></div>
          </form>
        </div>
      </div>
    </Block>;
  }
  async function confirmed() {
    if (asking === 'on') setOffer(await change<Offer>('/two-step/begin', { password }));
    if (asking === 'off') { await change('/two-step/disable', { password }); notify('Two-Step Sign-In Off'); reload(); }
    if (asking === 'codes') setCodes((await change<{ recovery_codes: string[] }>('/recovery-codes', { password })).recovery_codes);
    setPassword(''); setAsking(null);
  }
  return <Block title="Two-Step Sign-In" status={status}>
    {security.two_step && <p className="small muted number">Recovery Codes Left: {security.recovery_codes_left}</p>}
    {asking
      ? <form className="stack" onSubmit={event => { event.preventDefault(); void action.run(confirmed); }}>
        {action.error && <Alert tone="error">{action.error === 'Wrong address or password.' ? 'Wrong password.' : action.error}</Alert>}
        <Field label="Password" type="password" value={password} onChange={setPassword} autoComplete="current-password" autoFocus/>
        <div className="row"><Button type="submit" kind={asking === 'off' ? 'danger' : 'primary'} disabled={action.busy || !password}>Continue</Button>
          <Button onClick={() => { setAsking(null); setPassword(''); }}>Cancel</Button></div>
      </form>
      : <div className="row">
        {security.two_step
          ? <><Button icon="KeyOutlined" onClick={() => setAsking('codes')}>New Recovery Codes</Button>
            {!security.required && <Button kind="danger" onClick={() => setAsking('off')}>Turn Off</Button>}</>
          : <Button kind="primary" icon="ShieldOutlined" onClick={() => setAsking('on')}>Turn On</Button>}
      </div>}
  </Block>;
}

export function RecoveryCodes({ codes, onDone }: { codes: string[]; onDone: () => void }) {
  const text = codes.join('\n');
  return <div className="stack">
    <Alert tone="warning">Shown once. Each code signs in once without the app.</Alert>
    <ol className="wm-codes mono">{codes.map(code => <li key={code}>{code}</li>)}</ol>
    <div className="row">
      <Button icon="ContentCopyOutlined" onClick={() => { void navigator.clipboard.writeText(text); }}>Copy</Button>
      <a className="btn" href={`data:text/plain;charset=utf-8,${encodeURIComponent(text + '\n')}`} download="recovery-codes.txt"><Icon name="FileDownloadOutlined" size={18}/>Download</a>
      <Button kind="primary" onClick={onDone}>Done</Button>
    </div>
  </div>;
}

function MailAppsSection({ security, reload, notify }: { security: Security | null; reload: () => void; notify: Notify }) {
  const [connection, setConnection] = useState<Connection | null>(null);
  useEffect(() => { get<Connection>('/connection').then(setConnection).catch(failure => notify((failure as Error).message, 'error')); }, [notify, security?.two_step]);
  if (!connection) return <Skeleton/>;
  return <div className="stack" style={{ ['--gap' as string]: '28px' }}>
    {[connection.incoming, connection.outgoing].map(endpoint => <Block key={endpoint.protocol} title={endpoint.protocol === 'IMAP' ? 'Incoming Mail (IMAP)' : 'Outgoing Mail (SMTP)'}>
      <dl className="wm-connection">
        {([['Server', endpoint.host], ['Port', String(endpoint.port)], ['Security', endpoint.security], ['Username', endpoint.username]] as const).map(([label, value]) => <CopyRow key={label} label={label} value={value} notify={notify}/>)}
        <dt>Password</dt><dd>{connection.app_passwords ? 'An App Password (below)' : 'Your Mailbox Password'}</dd>
      </dl>
    </Block>)}
    {security?.two_step
      ? <AppPasswords security={security} reload={reload} notify={notify}/>
      : <Block title="App Passwords"><p className="small muted">With Two-Step Sign-In on, each mail app gets its own password here.</p></Block>}
  </div>;
}

function CopyRow({ label, value, notify }: { label: string; value: string; notify: Notify }) {
  return <>
    <dt>{label}</dt>
    <dd className="row nowrap">
      <span className="mono grow keep-case">{value}</span>
      <IconButton small label={`Copy ${label}`} icon="ContentCopyRounded" onClick={() => { void navigator.clipboard.writeText(value).then(() => notify(`Copied ${label}`), () => notify('Copy failed', 'error')); }}/>
    </dd>
  </>;
}

function AppPasswords({ security, reload, notify }: { security: Security; reload: () => void; notify: Notify }) {
  const [name, setName] = useState('');
  const [made, setMade] = useState<{ name: string; password: string } | null>(null);
  const action = useAction(notify);
  return <Block title="App Passwords">
    {made && <div className="wm-made stack">
      <Alert tone="success">{made.name}: shown once. Use it as the password in that app.</Alert>
      <div className="row nowrap"><code className="mono wm-secret grow">{made.password}</code>
        <IconButton label="Copy App Password" icon="ContentCopyRounded" onClick={() => { void navigator.clipboard.writeText(made.password).then(() => notify('Copied App Password')); }}/></div>
      <div className="row"><Button onClick={() => setMade(null)}>Done</Button></div>
    </div>}
    <form className="row nowrap wm-sender-add" onSubmit={event => { event.preventDefault(); void action.run(async () => {
      const result = await change<{ password: string }>('/app-passwords', { name });
      setMade({ name: name.trim(), password: result.password }); setName(''); reload();
    }); }}>
      <Field label="App or Device" value={name} onChange={setName} placeholder="iPhone Mail" maxLength={64} className="grow"/>
      <Button type="submit" icon="AddRounded" disabled={action.busy || !name.trim()}>Create</Button>
    </form>
    {action.error && <Alert tone="error">{action.error}</Alert>}
    {security.app_passwords.length > 0 && <ul className="wm-apps">
      {security.app_passwords.map(app => <li key={app.id} className="row nowrap">
        <Icon name="KeyOutlined"/>
        <span className="grow keep-case">{app.name}</span>
        <Tooltip title={app.last_used ? `Last used ${formatDate(app.last_used)}` : 'Not used yet'}><span className="small muted number">{formatDate(app.created)}</span></Tooltip>
        <IconButton small danger label={`Delete ${app.name}`} icon="DeleteOutlined" onClick={() => { void action.run(async () => {
          await change(`/app-passwords/${app.id}`, {}, 'DELETE'); notify('App Password Deleted'); reload();
        }); }}/>
      </li>)}
    </ul>}
  </Block>;
}
