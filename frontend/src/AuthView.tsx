import { useEffect, useState } from 'react';
import { adminEmail, api, type Enrollment } from './api';
import { CodeInput, EnrollmentMaterial } from './components';
import { Icon } from './icons';
import { Alert, Button, Field } from './kit';

export function AuthView({ onLogin, onCodes }: { onLogin: () => void; onCodes: (codes: string[]) => void }) {
  const [setup, setSetup] = useState(false);
  const [token, setToken] = useState('');
  const [password, setPassword] = useState('');
  const [challenge, setChallenge] = useState('');
  const [material, setMaterial] = useState<Enrollment | null>(null);
  const [factor, setFactor] = useState<'totp' | 'email' | 'recovery'>('totp');
  const [code, setCode] = useState('');
  const [otpAvailable, setOtpAvailable] = useState(false);
  const [resendAt, setResendAt] = useState(0);
  const [seconds, setSeconds] = useState(0);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    const timer = setInterval(() => setSeconds(Math.max(0, Math.ceil((resendAt - Date.now()) / 1000))), 1000);
    return () => clearInterval(timer);
  }, [resendAt]);
  function clear() { setPassword(''); setCode(''); setChallenge(''); setMaterial(null); setToken(''); setError(''); setFactor('totp'); }
  async function submit() {
    setBusy(true); setError('');
    try {
      if (setup && !material) setMaterial(await api<Enrollment>('/setup', { token }));
      else if (setup) {
        const result = await api<{ recovery_codes: string[] }>('/setup', { token, password, code });
        clear(); setSetup(false); onCodes(result.recovery_codes);
      } else if (!challenge) {
        const result = await api<{ challenge: string; email_otp_available: boolean }>('/login', { email: adminEmail, password });
        setChallenge(result.challenge); setOtpAvailable(result.email_otp_available); setPassword('');
      } else { await api('/2fa/verify', { challenge, factor, code }); clear(); onLogin(); }
    } catch (failure) { setError((failure as Error).message); }
    finally { setBusy(false); }
  }
  async function emailCode() {
    setBusy(true);
    try { await api('/2fa/send-otp', { challenge, purpose: 'login' }); setFactor('email'); setCode(''); setResendAt(Date.now() + 60000); setSeconds(60); }
    catch (failure) { setError((failure as Error).message); } finally { setBusy(false); }
  }
  const title = setup ? 'Set up your dashboard' : challenge ? 'One more step' : 'Welcome back';
  const action = busy ? 'Verifying…' : setup ? material ? 'Finish setup' : 'Start protected setup' : challenge ? 'Verify and sign in' : 'Continue securely';
  return <div className="auth-stage"><div className="auth-card">
    <div className="auth-icon"><Icon name="ShieldOutlined" size={24}/></div>
    <h1 style={{ marginBottom: 24 }}>{title}</h1>
    <form className="stack" style={{ ['--gap' as string]: '20px' }} onSubmit={event => { event.preventDefault(); void submit(); }}>
      {error && <Alert tone="error">{error}</Alert>}
      {setup && !material && <Field label="Private bootstrap token" type="password" autoComplete="off" value={token} onChange={setToken} hint="From your operator"/>}
      {material && <EnrollmentMaterial material={material}/>}
      {((!setup && !challenge) || material) && <Field label={setup ? 'New master password' : 'Master password'} type="password"
        autoComplete={setup ? 'new-password' : 'current-password'} value={password} onChange={setPassword}
        hint={setup ? 'At least 16 characters' : undefined}/>}
      {(challenge || material) && (factor === 'recovery' && !setup
        ? <Field label="Recovery code" autoComplete="off" value={code} onChange={setCode}/>
        : <CodeInput value={code} onChange={setCode}/>)}
      <Button type="submit" kind="primary" block disabled={busy} style={{ minHeight: 44 }}>{action}</Button>
      {challenge && <>
        <Button block onClick={() => { setFactor(factor === 'recovery' ? 'totp' : 'recovery'); setCode(''); }}>{factor === 'recovery' ? 'Use authenticator' : 'Use a recovery code'}</Button>
        {otpAvailable && <Button block className="keep-case" disabled={seconds > 0 || busy} onClick={() => { void emailCode(); }}>{seconds ? `Send again in ${seconds}s` : `Email a code to ${adminEmail}`}</Button>}
      </>}
    </form>
    <hr className="divider" style={{ margin: '24px 0' }}/>
    <Button block kind={challenge ? 'quiet' : 'outlined'} onClick={() => { if (challenge) { clear(); return; } clear(); setSetup(!setup); }}>{setup ? 'Return to sign in' : challenge ? 'Start over' : 'First time? Protected setup'}</Button>
    {!challenge && <span className="auth-footer">{adminEmail} · RSalehin24.ME</span>}
  </div></div>;
}
