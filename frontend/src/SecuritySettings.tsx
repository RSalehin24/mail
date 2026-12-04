import { useEffect, useState } from 'react';
import { LoadingState } from './PageState';
import { Icon, type IconName } from './icons';
import { Alert, Button, Field, Switch } from './kit';
import { Dialog, Tooltip } from './overlays';
import { ApiError, api, type Authorize, type Enrollment } from './api';
import { CodeInput, EnrollmentMaterial } from './components';

export function SecuritySettings({ authorize, onRevoked, onDeliverySettings }: { onDeliverySettings: () => void; authorize: Authorize; onRevoked: (codes: string[]) => void }) {
  const [dialog, setDialog] = useState<'password' | 'authenticator' | 'recovery' | null>(null);
  const [password, setPassword] = useState('');
  const [confirmation, setConfirmation] = useState('');
  const [material, setMaterial] = useState<Enrollment | null>(null);
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const [emailAuth, setEmailAuth] = useState<{ enabled: boolean; delivery_verified: boolean; available: boolean; sender: string; recipient: string } | null>(null);
  const [emailError, setEmailError] = useState('');
  useEffect(() => { void api<NonNullable<typeof emailAuth>>('/security/email-authentication').then(setEmailAuth).catch(failure => setEmailError((failure as Error).message)); }, []);
  const [error, setError] = useState('');
  const validPassword = [...password].length >= 16 && new TextEncoder().encode(password).length <= 1024 && password === confirmation;
  function close() { if (busy) return; setDialog(null); setPassword(''); setConfirmation(''); setMaterial(null); setCode(''); setError(''); }
  function perform(operation: () => Promise<void>) {
    authorize(async () => {
      setBusy(true); setError('');
      try { await operation(); }
      catch (failure) {
        if (failure instanceof ApiError && ['recent_authentication_required', 'authentication_required'].includes(failure.code)) throw failure;
        setError((failure as Error).message);
      } finally { setBusy(false); }
    });
  }
  const cards: { id: 'password' | 'authenticator' | 'recovery'; title: string; icon: IconName; hint: string; action: string }[] = [
    { id: 'password', title: 'Master password', icon: 'LockOutlined', hint: 'The password you sign in with', action: 'Change password' },
    { id: 'authenticator', title: 'Authenticator app', icon: 'ShieldOutlined', hint: 'Move two-step verification to a new phone or app', action: 'Replace authenticator' },
    { id: 'recovery', title: 'Recovery codes', icon: 'KeyOutlined', hint: 'Backup codes for when the authenticator is unavailable', action: 'Replace recovery codes' },
  ];
  function toggleEmail(checked: boolean) {
    authorize(async () => {
      setBusy(true); setEmailError('');
      try { setEmailAuth(await api<NonNullable<typeof emailAuth>>('/security/email-authentication', { enabled: checked }, 'PUT')); }
      catch (failure) { if (failure instanceof ApiError && ['recent_authentication_required', 'authentication_required'].includes(failure.code)) throw failure; setEmailError((failure as Error).message); }
      finally { setBusy(false); }
    });
  }
  function savePassword() {
    if (validPassword && !busy) perform(async () => { await api('/security/password', { password }); setPassword(''); setConfirmation(''); setDialog(null); onRevoked([]); });
  }
  function replaceAuthenticator() {
    perform(async () => {
      if (!material) setMaterial(await api<Enrollment>('/security/totp', {}));
      else { const result = await api<{ recovery_codes: string[] }>('/security/totp', { code }); setMaterial(null); setCode(''); setDialog(null); onRevoked(result.recovery_codes); }
    });
  }
  function replaceCodes() {
    perform(async () => { const result = await api<{ recovery_codes: string[] }>('/security/recovery-codes', {}); setDialog(null); onRevoked(result.recovery_codes); });
  }
  const actions = <><Button kind="quiet" disabled={busy} onClick={close}>Cancel</Button>
    {dialog === 'password' && <Button kind="primary" type="submit" form="master-password-form" disabled={busy || !validPassword}>Save new password</Button>}
    {dialog === 'authenticator' && <Button kind="primary" disabled={busy || (!!material && code.replace(/\D/g, '').length !== 6)} onClick={replaceAuthenticator}>{material ? 'Confirm new authenticator' : 'Verify and continue'}</Button>}
    {dialog === 'recovery' && <Button kind="primary" disabled={busy} onClick={replaceCodes}>Generate new codes</Button>}</>;
  return <section className="stack" style={{ ['--gap' as string]: '24px' }} aria-labelledby="security-heading">
    <h2 id="security-heading" className="visually-hidden">Security</h2>
    <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(220px, 1fr))', gap: 16 }}>
      {cards.map(card => <section className="panel stack" key={card.id} style={{ ['--gap' as string]: '12px', alignItems: 'flex-start' }}>
        <span className="auth-icon" style={{ width: 40, height: 40, margin: 0, borderRadius: 10 }}><Icon name={card.icon}/></span>
        <Tooltip title={card.hint} placement="right"><h3 tabIndex={0} className="help">{card.title}</h3></Tooltip>
        <Button onClick={() => { setError(''); setDialog(card.id); }}>{card.action}</Button>
      </section>)}
    </div>
    <section className="panel"><div className="stack">
      <h3>Email verification codes</h3>
      {emailError && <Alert tone="error">{emailError}</Alert>}
      {!emailAuth && !emailError && <LoadingState label="Loading email authentication settings…"/>}
      {emailAuth && <>
        {emailAuth.delivery_verified ? <Alert tone="success">Email delivery verified</Alert> : <Alert>Verify outgoing email first to allow codes by email.</Alert>}
        <Switch label="Allow a code by email instead of the authenticator app" checked={emailAuth.enabled} disabled={busy || (!emailAuth.enabled && !emailAuth.delivery_verified)} onChange={toggleEmail}/>
        {emailAuth.enabled && !emailAuth.available && <p className="small tone-text-warning">Verify outgoing email again to use email codes.</p>}
      </>}
      <Button style={{ alignSelf: 'flex-start' }} onClick={onDeliverySettings}>Verify administrator email delivery</Button>
    </div></section>
    {dialog && <Dialog title={dialog === 'password' ? 'Change master password' : dialog === 'authenticator' ? 'Replace authenticator app' : 'Replace recovery codes'} titleId="security-dialog-title" onClose={busy ? undefined : close} actions={actions}>
      <div className="stack" style={{ ['--gap' as string]: '20px' }}>
        {error && <Alert tone="error">{error}</Alert>}
        {dialog === 'password' && <form id="master-password-form" className="stack" onSubmit={event => { event.preventDefault(); savePassword(); }}>
          <Alert>Signs out every session.</Alert>
          <Field autoFocus label="New password" type="password" autoComplete="new-password" value={password} disabled={busy} onChange={setPassword} hint="At least 16 characters; at most 1,024 UTF-8 bytes"/>
          <Field label="Confirm new password" type="password" autoComplete="new-password" value={confirmation} disabled={busy} onChange={setConfirmation} error={!!confirmation && password !== confirmation} hint={confirmation && password !== confirmation ? 'Passwords do not match.' : 'Enter the same password again.'}/>
        </form>}
        {dialog === 'authenticator' && (!material
          ? <Alert>Your current authenticator stays active until you confirm the new one. Confirming replaces your recovery codes and signs out every session.</Alert>
          : <>
            <h3>Set up your new authenticator</h3>
            <EnrollmentMaterial material={material}/><CodeInput value={code} onChange={setCode}/>
            <p className="small muted">Expires in ten minutes. If you just used a code, wait for the next one.</p>
          </>)}
        {dialog === 'recovery' && <Alert tone="warning">All existing recovery codes stop working. The five new codes are shown once, and you will be signed out.</Alert>}
      </div>
    </Dialog>}
  </section>;
}
