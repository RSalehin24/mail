import { useState } from 'react';
import { change } from './api';
import { Icon } from '../icons';
import { Alert, Button, Field } from '../kit';

export function SignIn({ onSignedIn }: { onSignedIn: () => void }) {
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  async function submit() {
    setBusy(true); setError('');
    try { await change('/login', { email, password }); setPassword(''); onSignedIn(); }
    catch (failure) { setError((failure as Error).message); }
    finally { setBusy(false); }
  }
  return <div className="auth-stage"><div className="auth-card">
    <div className="auth-icon"><Icon name="MailOutlineRounded" size={24}/></div>
    <h1 style={{ marginBottom: 24 }}>Sign In</h1>
    <form className="stack" style={{ ['--gap' as string]: '20px' }} onSubmit={event => { event.preventDefault(); void submit(); }}>
      {error && <Alert tone="error">{error}</Alert>}
      <Field label="Email Address" type="email" autoComplete="username" value={email} onChange={setEmail} autoFocus/>
      <Field label="Password" type="password" autoComplete="current-password" value={password} onChange={setPassword}/>
      <Button type="submit" kind="primary" block disabled={busy || !email || !password} style={{ minHeight: 44 }}>{busy ? 'Signing In…' : 'Sign In'}</Button>
    </form>
  </div></div>;
}
