import { useState } from 'react';
import { change } from './api';
import { Icon } from '../icons';
import { Alert, Button, Field } from '../kit';

type Step = { kind: 'password' } | { kind: 'code'; challenge: string; recovery: boolean };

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
        const result = await change<{ two_step?: boolean; challenge?: string }>('/login', { email, password });
        setPassword('');
        if (result.two_step && result.challenge) setStep({ kind: 'code', challenge: result.challenge, recovery: false });
        else onSignedIn();
      } else {
        await change('/login/code', { challenge: step.challenge, code });
        onSignedIn();
      }
    } catch (failure) {
      const message = (failure as Error).message;
      // An expired or overused second step starts again from the password.
      if (step.kind === 'code' && /sign in/i.test(message)) { setStep({ kind: 'password' }); setCode(''); }
      setError(step.kind === 'code' && !/sign in/i.test(message) ? 'Wrong code.' : message);
    } finally { setBusy(false); }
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
