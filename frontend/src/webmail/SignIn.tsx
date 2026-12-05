import { useEffect, useState } from 'react';
import { change } from './api';
import { RecoveryCodes } from './Settings';
import { Tooltip } from '../overlays';
import { Icon } from '../icons';
import { Alert, Button, Field } from '../kit';

type Step = { kind: 'password' } | { kind: 'code'; challenge: string; recovery: boolean }
  | { kind: 'setup'; challenge: string } | { kind: 'codes'; codes: string[] };
type Offer = { secret: string; qr: string };

/** The password, then (with two-step sign-in on) the authenticator's code or a recovery code. */
export function SignIn({ onSignedIn }: { onSignedIn: () => void }) {
  const [step, setStep] = useState<Step>({ kind: 'password' });
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  async function submit() {
    setBusy(true); setError('');
    try {
      if (step.kind === 'password') {
        const result = await change<{ two_step?: boolean; two_step_setup?: boolean; challenge?: string }>('/login', { email, password });
        setPassword('');
        if (result.two_step && result.challenge) setStep({ kind: 'code', challenge: result.challenge, recovery: false });
        else if (result.two_step_setup && result.challenge) setStep({ kind: 'setup', challenge: result.challenge });
        else onSignedIn();
      } else if (step.kind === 'setup') {
        const result = await change<{ recovery_codes: string[] }>('/login/setup/enable', { challenge: step.challenge, code });
        setCode(''); setStep({ kind: 'codes', codes: result.recovery_codes });
      } else if (step.kind === 'code') {
        await change('/login/code', { challenge: step.challenge, code });
        onSignedIn();
      }
    } catch (failure) {
      const message = (failure as Error).message;
      // An expired or overused second step starts again from the password.
      const second = step.kind === 'code' || step.kind === 'setup';
      if (second && /sign in/i.test(message)) { setStep({ kind: 'password' }); setCode(''); }
      setError(second && !/sign in/i.test(message) ? 'Wrong code.' : message);
    } finally { setBusy(false); }
  }
  if (step.kind === 'codes') {
    return <div className="auth-stage"><div className="auth-card wm-setup-card">
      <div className="auth-icon"><Icon name="KeyOutlined" size={24}/></div>
      <h1 style={{ marginBottom: 24 }}>Recovery Codes</h1>
      <RecoveryCodes codes={step.codes} onDone={onSignedIn}/>
    </div></div>;
  }
  if (step.kind === 'setup') {
    return <SetupStep challenge={step.challenge} code={code} setCode={setCode} error={error} busy={busy}
      onSubmit={() => { void submit(); }} onRestart={() => { setStep({ kind: 'password' }); setCode(''); setError(''); }}/>;
  }
  const codeStep = step.kind === 'code';
  return <div className="auth-stage"><div className="auth-card">
    <div className="auth-icon"><Icon name={codeStep ? 'ShieldOutlined' : 'MailOutlineRounded'} size={24}/></div>
    <h1 style={{ marginBottom: 24 }}>{codeStep ? 'Two-Step Sign-In' : 'Sign In'}</h1>
    <form className="stack" style={{ ['--gap' as string]: '20px' }} onSubmit={event => { event.preventDefault(); void submit(); }}>
      {error && <Alert tone="error">{error}</Alert>}
      {codeStep
        ? <Field key={step.recovery ? 'recovery' : 'code'} label={step.recovery ? 'Recovery Code' : 'Authenticator Code'} value={code} onChange={setCode}
          autoComplete="one-time-code" autoFocus maxLength={step.recovery ? 19 : 6}
          placeholder={step.recovery ? 'xxxx-xxxx-xxxx-xxxx' : '123456'}/>
        : <>
          <Field label="Email Address" type="email" autoComplete="username" value={email} onChange={setEmail} autoFocus/>
          <Field label="Password" type="password" autoComplete="current-password" value={password} onChange={setPassword}/>
        </>}
      <Button type="submit" kind="primary" block disabled={busy || (codeStep ? !code.trim() : !email || !password)} style={{ minHeight: 44 }}>
        {busy ? 'Signing In…' : codeStep ? 'Verify' : 'Sign In'}
      </Button>
      {step.kind === 'code' && <>
        <Button block onClick={() => { setStep({ ...step, recovery: !step.recovery }); setCode(''); setError(''); }}>
          {step.recovery ? 'Use Authenticator Code' : 'Use a Recovery Code'}
        </Button>
        <Button block kind="quiet" onClick={() => { setStep({ kind: 'password' }); setCode(''); setError(''); }}>Start Over</Button>
      </>}
    </form>
  </div></div>;
}

/** Two-step sign-in the administrator requires (D-264): set it up before the mail opens. */
function SetupStep({ challenge, code, setCode, error, busy, onSubmit, onRestart }: {
  challenge: string; code: string; setCode: (value: string) => void; error: string; busy: boolean;
  onSubmit: () => void; onRestart: () => void;
}) {
  const [offer, setOffer] = useState<Offer | null>(null);
  const [failed, setFailed] = useState('');
  useEffect(() => {
    change<Offer>('/login/setup', { challenge }).then(setOffer).catch(failure => setFailed((failure as Error).message));
  }, [challenge]);
  return <div className="auth-stage"><div className="auth-card wm-setup-card">
    <div className="auth-icon"><Icon name="ShieldOutlined" size={24}/></div>
    <h1 style={{ marginBottom: 24 }}>Set Up Two-Step Sign-In</h1>
    <form className="stack" style={{ ['--gap' as string]: '20px' }} onSubmit={event => { event.preventDefault(); onSubmit(); }}>
      {(failed || error) && <Alert tone="error">{failed || error}</Alert>}
      {offer && <div className="wm-offer">
        <img src={offer.qr} alt="QR code for the authenticator" width={168} height={168}/>
        <Tooltip title="Type this into the authenticator if it cannot scan"><code className="mono small wm-secret">{offer.secret}</code></Tooltip>
      </div>}
      <Field label="Code From the App" value={code} onChange={setCode} autoComplete="one-time-code" maxLength={6} autoFocus/>
      <Button type="submit" kind="primary" block disabled={busy || !offer || code.trim().length !== 6} style={{ minHeight: 44 }}>{busy ? 'Turning On…' : 'Turn On'}</Button>
      <Button block kind="quiet" onClick={onRestart}>Start Over</Button>
    </form>
  </div></div>;
}
