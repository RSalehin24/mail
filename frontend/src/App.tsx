import { useCallback, useEffect, useRef, useState } from 'react';
import { Alert, Button, IconButton } from './kit';
import { Drawer, Toast } from './overlays';
import { ApiError, api, clearSessionData } from './api';
import { AuthView } from './AuthView';
import { Dashboard } from './Dashboard';
import { Overview } from './Overview';
import { SettingsView } from './SettingsView';
import { ConfirmPassword, Reauthenticate, RecoveryCodes } from './components';
import { ThemeToggle } from './ThemeToggle';
import { navigate, usePath } from './navigation';
import { MailboxPage } from './MailboxPage';
import { DeletedMailboxes } from './DeletedMailboxes';
import { ServerPage } from './ServerPage';
import { Forwarding } from './Forwarding';
import { OutgoingDelivery } from './OutgoingDelivery';
import { BackupSettings } from './BackupSettings';
import { IncomingDelivery } from './IncomingDelivery';
import { NavigationList } from './Navigation';
import { DomainSettings } from './DomainSettings';
import { SetupSite } from './SetupSite';
import { SetupChecklist, useChecklist } from './SetupChecklist';
import { useCompactRail } from './theme';
import { DomainScopeProvider, DomainSwitcher } from './domainScope';

export function App() {
  const [authenticated, setAuthenticated] = useState(false);
  const [ready, setReady] = useState(false);
  // Setup mode (R9 10.2): a server with no site serves only the setup form.
  const [siteRequired, setSiteRequired] = useState(false);
  useEffect(() => {
    void fetch('/api/status').then(response => response.json())
      .then((status: { setup?: string }) => setSiteRequired(status.setup === 'site_required')).catch(() => {});
  }, []);
  const [sessionError, setSessionError] = useState('');
  const path = usePath();
  const view = path === '/' ? 'overview' : path === '/forwarding' ? 'forwarding' : path === '/settings' ? 'settings' : path === '/server' ? 'server' : path === '/deleted' ? 'deleted' : path === '/outgoing' ? 'outgoing' : path === '/incoming' ? 'incoming' : path === '/backups' ? 'backups' : path === '/domains' ? 'domains' : path === '/setup' ? 'setup' : 'mailboxes';
  const match = /^\/mailboxes\/([^/]+)\/(details|configuration|connections)$/.exec(path);
  const [toast, setToast] = useState<{ text: string; severity: 'success' | 'error' } | null>(null);
  const notify = useCallback((text: string) => setToast(text ? { text, severity: 'success' } : null), []);
  const closeToast = useCallback(() => setToast(null), []);
  const [codes, setCodes] = useState<string[]>([]);
  const [reauth, setReauth] = useState(false);
  const [confirmation, setConfirmation] = useState(false);
  const [navigation, setNavigation] = useState(false);
  const closeNavigation = useCallback(() => setNavigation(false), []);
  const [compactRail, chooseCompactRail] = useCompactRail();
  const setup = useChecklist(authenticated);
  const setupPending = !!setup.checklist && !setup.checklist.steps.finished;
  const pending = useRef<(() => Promise<void>) | null>(null);
  const checkSession = useCallback(async () => {
    setSessionError(''); setReady(false);
    try { await api('/session'); setAuthenticated(true); }
    catch (failure) {
      if (failure instanceof ApiError && failure.status === 401 && failure.code === 'authentication_required') setAuthenticated(false);
      else setSessionError((failure as Error).message);
    } finally { setReady(true); }
  }, []);
  useEffect(() => { void checkSession(); }, [checkSession]);
  useEffect(() => {
    const expired = () => { setAuthenticated(false); setCodes([]); pending.current = null; setReauth(false); setConfirmation(false); };
    window.addEventListener('mail-admin-session-expired', expired);
    return () => { window.removeEventListener('mail-admin-session-expired', expired); };
  }, []);
  useEffect(() => {
    if (authenticated) for (const endpoint of ['/telemetry', '/accounts', '/diagnostics', '/domains']) void api(endpoint).catch(() => {});
  }, [authenticated]);
  function revoke(values: string[]) { clearSessionData(); setAuthenticated(false); setCodes(values); pending.current = null; setReauth(false); }
  const execute = useCallback(async (operation: () => Promise<void>) => {
    try { await operation(); }
    catch (failure) {
      if (failure instanceof ApiError && failure.code === 'recent_authentication_required') {
        pending.current = operation; setReauth(true); return;
      }
      if (failure instanceof ApiError && failure.code === 'password_confirmation_required') {
        pending.current = operation; setConfirmation(true); return;
      }
      if (failure instanceof ApiError && failure.status === 401 && failure.code === 'authentication_required') setAuthenticated(false);
      setToast({ text: (failure as Error).message, severity: 'error' });
    }
  }, []);
  function authorize(operation: () => Promise<void>) {
    void execute(operation);
  }
  const content = !ready ? <p className="muted">Checking your session…</p>
    : sessionError ? <Alert tone="error" action={<Button small onClick={() => { void checkSession(); }}>Retry</Button>}>Session check unavailable: {sessionError}</Alert>
    : match ? <MailboxPage key={match[1]} encodedEmail={match[1]} tab={match[2]} authorize={authorize} notify={notify}/>
    : view === 'deleted' ? <DeletedMailboxes authorize={authorize} notify={notify}/>
    : view === 'forwarding' ? <Forwarding authorize={authorize} notify={notify}/>
    : view === 'incoming' ? <IncomingDelivery authorize={authorize} notify={notify}/>
    : view === 'backups' ? <BackupSettings notify={notify}/>
    : view === 'outgoing' ? <OutgoingDelivery authorize={authorize} notify={notify}/>
    : view === 'server' ? <ServerPage/>
    : view === 'domains' ? <DomainSettings authorize={authorize} notify={notify}/>
    : view === 'setup' ? <SetupChecklist authorize={authorize} notify={notify}/>
    : view === 'settings' ? <SettingsView authorize={authorize} notify={notify} onRevoked={revoke}/>
    : view === 'overview' ? <Overview/>
    : path === '/mailboxes' ? <Dashboard authorize={authorize} notify={notify}/>
    : <Alert tone="warning" action={<Button small onClick={() => navigate('/')}>Go To Overview</Button>}>Page not found.</Alert>;
  const home = <a href="/" onClick={event => { if (authenticated) { event.preventDefault(); navigate('/'); setNavigation(false); } }} aria-label="RSalehin24.ME home" className="brand-link">RSalehin24.ME</a>;
  const topBar = <header className={authenticated ? 'top-bar signed-in' : 'top-bar'}>
    {authenticated && <IconButton label="Open navigation" icon="MenuOutlined" className="menu-button" onClick={() => setNavigation(true)}/>}
    {home}<span className="grow"/>
    {authenticated && <DomainSwitcher/>}
    <ThemeToggle/>
    {authenticated && <IconButton label="Sign out" icon="LogoutOutlined" onClick={() => { void execute(async () => { await api('/logout', {}); revoke([]); }); }}/>}
  </header>;
  const signedIn = authenticated || !ready || !!sessionError;
  if (siteRequired) return <SetupSite/>;
  return <DomainScopeProvider active={authenticated} refreshKey={path}>
    {navigation && authenticated && <Drawer label="Navigation" onClose={closeNavigation}><NavigationList current={view} onNavigate={closeNavigation} setupPending={setupPending}/></Drawer>}
    <div className="shell">
      {authenticated && <aside className={compactRail ? 'rail compact' : 'rail'}>
        <div className="rail-head">
          <IconButton label={compactRail ? 'Show navigation labels' : 'Hide navigation labels'} icon="MenuOutlined" className="rail-toggle" aria-expanded={!compactRail} onClick={() => chooseCompactRail(!compactRail)}/>
          {!compactRail && <span className="rail-name">Mail Admin</span>}
        </div>
        <NavigationList current={view} compact={compactRail} setupPending={setupPending}/>
      </aside>}
      <div className="main">
        {topBar}
        {!authenticated && ready && !sessionError ? <AuthView onLogin={() => { setAuthenticated(true); navigate('/'); }} onCodes={setCodes}/>
          : signedIn && <main className="page">{content}</main>}
      </div>
    </div>
    {confirmation && <ConfirmPassword onCancel={() => { pending.current = null; setConfirmation(false); }} onVerified={() => {
      setConfirmation(false); const operation = pending.current; pending.current = null; if (operation) void execute(operation);
    }}/>}
    {reauth && <Reauthenticate onCancel={() => { pending.current = null; setReauth(false); }} onVerified={() => {
      setReauth(false); const operation = pending.current; pending.current = null; if (operation) void execute(operation);
    }}/>}
    {codes.length > 0 && <RecoveryCodes codes={codes} onSaved={() => setCodes([])}/>}
    {toast && <Toast text={toast.text} tone={toast.severity} onClose={closeToast}/>}
  </DomainScopeProvider>;
}
