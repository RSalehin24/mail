import { useRef, useState } from 'react';
import { api, type Enrollment } from './api';
import { Alert, Button, Checkbox, Field } from './kit';
import { Dialog, Tooltip } from './overlays';

const OWNER = 'rsalehin24@gmail.com';

export function CodeInput({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  const inputs = useRef<(HTMLInputElement | null)[]>([]);
  function paste(text: string) {
    const digits = text.replace(/\D/g, '').slice(0, 6);
    onChange(digits); inputs.current[Math.min(digits.length, 5)]?.focus();
  }
  return <div className="code-input" role="group" aria-label="Six digit verification code">
    {Array.from({ length: 6 }, (_, index) => <input key={index} ref={element => { inputs.current[index] = element; }}
      aria-label={`Digit ${index + 1} of 6`} inputMode="numeric" autoComplete={index === 0 ? 'one-time-code' : 'off'}
      autoFocus={index === 0} value={(value[index] ?? '').trim()} maxLength={6}
      onPaste={event => { event.preventDefault(); paste(event.clipboardData.getData('text')); }}
      onChange={event => {
        const digits = event.target.value.replace(/\D/g, '');
        if (digits.length > 1) { paste(digits); return; }
        const next = value.padEnd(6, ' ').split(''); next[index] = digits || ' '; onChange(next.join(''));
        if (digits) inputs.current[index + 1]?.focus();
      }} onKeyDown={event => { if (event.key === 'Backspace' && !value[index]?.trim()) inputs.current[index - 1]?.focus(); }}/>)}
  </div>;
}

export function EnrollmentMaterial({ material }: { material: Enrollment }) {
  return <div className="stack" style={{ alignItems: 'center' }}>
    <img className="qr" src={material.qr} alt="Scan this QR code with your authenticator"/>
    <Tooltip title="Or type this secret into your authenticator"><code className="secret-text" tabIndex={0}>{material.secret}</code></Tooltip>
  </div>;
}

export function RecoveryCodes({ codes, onSaved }: { codes: string[]; onSaved: () => void }) {
  const [saved, setSaved] = useState(false);
  return <Dialog title="Save your recovery codes" titleId="recovery-title"
    actions={<Button kind="primary" disabled={!saved} onClick={onSaved}>Continue to login</Button>}>
    <div className="stack">
      <Alert tone="warning">Shown once. Keep them somewhere private. Each code works once.</Alert>
      {codes.map(code => <code className="secret-text" key={code}>{code}</code>)}
      <Checkbox checked={saved} onChange={setSaved} label="I saved all five recovery codes"/>
    </div>
  </Dialog>;
}

// Enter submits; the dialog stays open on a wrong password.
function onEnter(ready: boolean, action: () => void) {
  return (event: React.KeyboardEvent) => { if (event.key === 'Enter' && ready) { event.preventDefault(); action(); } };
}

export function ConfirmPassword({ onVerified, onCancel }: { onVerified: () => void; onCancel: () => void }) {
  const [password, setPassword] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  async function confirm() {
    setBusy(true); setError('');
    try { await api('/security/confirm', { email: OWNER, password }); setPassword(''); onVerified(); }
    catch (failure) { setError((failure as Error).message); }
    finally { setBusy(false); }
  }
  return <Dialog title="Confirm your password" titleId="confirm-title" size="narrow" onClose={busy ? undefined : onCancel}
    actions={<><Button kind="quiet" onClick={onCancel} disabled={busy}>Cancel</Button><Button kind="primary" onClick={() => { void confirm(); }} disabled={busy || !password}>Confirm</Button></>}>
    <div className="stack" onKeyDown={onEnter(!busy && !!password, () => { void confirm(); })}>
      {error && <Alert tone="error">{error}</Alert>}
      <Field label="Master password" type="password" value={password} autoFocus autoComplete="current-password" onChange={setPassword}/>
    </div>
  </Dialog>;
}

export function Reauthenticate({ onVerified, onCancel }: { onVerified: () => void; onCancel: () => void }) {
  const [password, setPassword] = useState('');
  const [challenge, setChallenge] = useState('');
  const [factor, setFactor] = useState<'totp' | 'recovery' | 'email'>('totp');
  const [emailAvailable, setEmailAvailable] = useState(false);
  const [code, setCode] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  async function verify() {
    setBusy(true); setError('');
    try {
      if (!challenge) {
        const result = await api<{ challenge: string; email_otp_available: boolean }>('/security/reauth', { email: OWNER, password });
        setChallenge(result.challenge); setEmailAvailable(result.email_otp_available); setPassword('');
      } else {
        await api('/security/reauth/verify', { challenge, factor, code });
        setCode(''); onVerified();
      }
    } catch (failure) { setError((failure as Error).message); }
    finally { setBusy(false); }
  }
  async function emailCode() {
    try { await api('/2fa/send-otp', { challenge, purpose: 'reauth' }); setFactor('email'); setCode(''); }
    catch (failure) { setError((failure as Error).message); }
  }
  const ready = !busy && (!challenge ? !!password : !!code.trim());
  const title = <Tooltip title="Password and a second factor; lasts five minutes"><span tabIndex={0} className="help">Verify it’s you</span></Tooltip>;
  return <Dialog title={title} titleId="reauth-title" size="narrow" onClose={busy ? undefined : onCancel}
    actions={<><Button kind="quiet" onClick={onCancel} disabled={busy}>Cancel</Button>
      <Button kind="primary" onClick={() => { void verify(); }} disabled={busy || (!challenge ? !password : !code)}>{challenge ? 'Verify second factor' : 'Verify password'}</Button></>}>
    <div className="stack" onKeyDown={onEnter(ready, () => { void verify(); })}>
      {error && <Alert tone="error">{error}</Alert>}
      {!challenge ? <Field label="Master password" type="password" value={password} autoFocus autoComplete="current-password" onChange={setPassword}/> : <>
        <div className="segmented" role="group" aria-label="Second factor">
          <button type="button" aria-pressed={factor === 'totp'} onClick={() => { setFactor('totp'); setCode(''); }}>Authenticator</button>
          <button type="button" aria-pressed={factor === 'recovery'} onClick={() => { setFactor('recovery'); setCode(''); }}>Recovery code</button>
        </div>
        {factor === 'recovery' ? <Field label="Recovery code" value={code} autoComplete="off" onChange={setCode}/> : <CodeInput value={code} onChange={setCode}/>}
        {emailAvailable ? <Button disabled={busy} onClick={() => { void emailCode(); }}>Send email code</Button>
          : <Tooltip title="Needs email authentication turned on and a confirmed delivery test"><span tabIndex={0} className="row"><Button disabled>Send email code</Button></span></Tooltip>}
      </>}
    </div>
  </Dialog>;
}
