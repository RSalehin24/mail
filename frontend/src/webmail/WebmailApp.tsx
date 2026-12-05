import { useCallback, useEffect, useState } from 'react';
import { ApiError, forgetSession, get } from './api';
import { Alert, Button } from '../kit';
import { SignIn } from './SignIn';
import { Mail } from './Mail';

type State = { kind: 'checking' } | { kind: 'signed-out' } | { kind: 'signed-in'; address: string } | { kind: 'failed'; message: string };

// Signed in or not: the session decides, and any request that finds it gone signs the page out.
export function WebmailApp() {
  const [state, setState] = useState<State>({ kind: 'checking' });
  const check = useCallback(async () => {
    try {
      const session = await get<{ address: string }>('/session');
      setState({ kind: 'signed-in', address: session.address });
    } catch (failure) {
      if (failure instanceof ApiError && failure.status === 401) setState({ kind: 'signed-out' });
      else setState({ kind: 'failed', message: (failure as Error).message });
    }
  }, []);
  useEffect(() => { void check(); }, [check]);
  useEffect(() => {
    const signedOut = () => { forgetSession(); leave(); setState({ kind: 'signed-out' }); };
    window.addEventListener('webmail-signed-out', signedOut);
    return () => window.removeEventListener('webmail-signed-out', signedOut);
  }, []);
  if (state.kind === 'checking') return <div className="auth-stage" aria-busy="true"/>;
  if (state.kind === 'failed') {
    return <div className="auth-stage"><div className="auth-card stack">
      <Alert tone="error">{state.message}</Alert>
      <Button kind="primary" onClick={() => { setState({ kind: 'checking' }); void check(); }}>Try Again</Button>
    </div></div>;
  }
  if (state.kind === 'signed-out') return <SignIn onSignedIn={() => { void check(); }}/>;
  return <Mail address={state.address} onSignedOut={() => { forgetSession(); leave(); setState({ kind: 'signed-out' }); }}/>;
}

/** Signing out forgets where the user was: the next user starts at the Inbox, not at a message
 * of someone else's that the address bar still names. */
function leave() {
  window.history.replaceState(null, '', '/');
}
