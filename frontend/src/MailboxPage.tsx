import { Forwarding } from './Forwarding';
import { useCallback, useEffect, useState } from 'react';
import { LoadingState } from './PageState';
import { Alert, Button, Switch, Tabs } from './kit';
import { ApiError, api, cached, type Authorize, type Mailbox, type Notify } from './api';
import { MailboxDetails } from './MailboxDetails';
import { ClientConfig, PasswordDialog } from './MailboxDialogs';
import { SenderVerification } from './SenderVerification';
import { RecoveryAction } from './RecoveryActions';
import { SendingHistory } from './SendingHistory';
import { formatDate } from './format';
import { mailboxPath, navigate } from './navigation';
import { InfoList, PageHeader, Section, StatusDot } from './ui';
import { Dialog } from './overlays';

const NOT_SET = <span className="muted">Not set</span>;
const TABS = [{ value: 'details', label: 'Details' }, { value: 'configuration', label: 'Configuration' }, { value: 'connections', label: 'Connection details' }];

export function MailboxPage({ encodedEmail, tab, authorize, notify }: {
  encodedEmail: string; tab: string; authorize: Authorize; notify: Notify;
}) {
  const [mailbox, setMailbox] = useState<Mailbox | null>(() => cached<Mailbox>(`/accounts/${encodedEmail}`) ?? null);
  const [error, setError] = useState('');
  const [dialog, setDialog] = useState('');
  const load = useCallback(async () => {
    try {
      const account = await api<Mailbox>(`/accounts/${encodedEmail}`);
      setMailbox(account); setError('');
    } catch (failure) { setError((failure as Error).message); }
  }, [encodedEmail]);
  useEffect(() => { void load(); }, [load]);
  const common = { authorize, notify, onChanged: () => { void load(); }, onClose: () => setDialog('') };
  const ready = mailbox?.status === 'ready';
  return <div className="stack" style={{ ['--gap' as string]: '24px' }}>
    <nav aria-label="Breadcrumb" className="breadcrumbs"><a href="/mailboxes" onClick={event => { event.preventDefault(); navigate('/mailboxes'); }}>Mailboxes</a><span aria-hidden>/</span><span className="keep-case" aria-current="page">{mailbox?.email ?? 'Mailbox'}</span></nav>
    {error && <Alert tone="error" action={<Button small onClick={() => { void load(); }}>Retry</Button>}>{error}</Alert>}
    {!mailbox && !error && <LoadingState label="Loading mailbox…"/>}
    {mailbox && <>
      <PageHeader title={mailbox.email} subtitle={mailbox.display_name || undefined} action={<StatusDot tone={ready ? 'success' : 'warning'} label={ready ? 'Ready' : 'Needs review'}/>}/>
      <Tabs value={tab} onChange={value => navigate(mailboxPath(mailbox.email, value))} items={TABS} label="Mailbox pages"/>
      {tab === 'details' && <div className="stack" style={{ ['--gap' as string]: '24px' }}>
        <Section title="Identity" action={<Button small onClick={() => navigate(mailboxPath(mailbox.email, 'configuration'))}>Edit</Button>}>
          <InfoList items={[
            { label: 'Display name', value: mailbox.display_name || NOT_SET },
            { label: 'Created', value: mailbox.created ? formatDate(mailbox.created) : NOT_SET },
            { label: 'Notes', value: mailbox.notes || NOT_SET },
            { label: 'Incoming mail', value: <StatusDot tone={ready ? 'success' : 'warning'} label={ready ? 'Ready' : 'Needs review'}/> },
          ]}/>
          {!ready && <Alert tone="warning" className="spaced">A recorded operation needs review before further changes.</Alert>}
        </Section>
        <SendingHistory mailbox={mailbox} authorize={authorize} notify={notify} onChanged={load} onSend={() => setDialog('verify')}/>
      </div>}
      {tab === 'configuration' && <div className="stack" style={{ ['--gap' as string]: '24px' }}>
        <MailboxDetails key={mailbox.updated ?? mailbox.display_name + mailbox.notes} mailbox={mailbox} {...common} embedded/>
        <Section title="Password" action={<Button onClick={() => setDialog('password')}>Change password</Button>}/>
        <Section title="Two-Step Sign-In" action={<div className="row">
          <StatusDot tone={mailbox.two_step ? 'success' : 'neutral'} label={mailbox.two_step ? 'On' : 'Off'}/>
          <Switch label="Require" checked={!!mailbox.two_step_required}
            onChange={required => authorize(async () => {
              await api(`/accounts/${encodeURIComponent(mailbox.email)}/two-step/required`, { required });
              notify(required ? 'Two-step sign-in required.' : 'Two-step sign-in no longer required.'); void load();
            })}/>
          {mailbox.two_step && <Button kind="danger" onClick={() => setDialog('two-step')}>Reset Two-Step</Button>}
        </div>}/>
        <section className="panel"><Forwarding mailbox={mailbox.email} authorize={authorize} notify={notify}/></section>
        <Section title="Delete mailbox" danger action={<Button kind="danger" onClick={() => setDialog('delete')}>Delete mailbox</Button>}/>
      </div>}
      {tab === 'connections' && <ClientConfig mailbox={mailbox} {...common} embedded/>}
      {dialog === 'password' && <PasswordDialog mailbox={mailbox} mode="reset" {...common}/>}
      {dialog === 'two-step' && <TwoStepReset email={mailbox.email} {...common}/>}
      {dialog === 'delete' && <RecoveryAction email={mailbox.email} {...common} onChanged={() => navigate('/mailboxes')}/>}
      {dialog === 'verify' && <SenderVerification emails={[mailbox.email]} mailboxes={[mailbox]} {...common} onChanged={load}/>}
    </>}
  </div>;
}

/** The owner turns a mailbox's two-step sign-in off, for a user who lost the authenticator
 * (D-261): the user signs in with the password alone and can turn it on again. */
function TwoStepReset({ email, onClose, onChanged, notify, authorize }: { email: string; onClose: () => void; onChanged: () => void; notify: Notify; authorize: Authorize }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  async function reset() {
    setBusy(true); setError('');
    try { await api(`/accounts/${encodeURIComponent(email)}/two-step/reset`, {}); notify('Two-step sign-in reset.'); onChanged(); onClose(); }
    catch (failure) {
      // A confirmation request is answered by `authorize`, which runs this again.
      if (!(failure instanceof ApiError && failure.code === 'password_confirmation_required')) setError((failure as Error).message);
      throw failure;
    }
    finally { setBusy(false); }
  }
  return <Dialog title="Reset Two-Step Sign-In" onClose={busy ? undefined : onClose} size="narrow"
    actions={<><Button onClick={onClose} disabled={busy}>Cancel</Button>
      <Button kind="danger" disabled={busy} onClick={() => authorize(reset)}>Reset Two-Step</Button></>}>
    <div className="stack">
      {error && <Alert tone="error">{error}</Alert>}
      <InfoList items={[{ label: 'Mailbox', value: <span className="keep-case">{email}</span> }, { label: 'After', value: 'Password only; mail apps use the mailbox password' }]}/>
    </div>
  </Dialog>;
}
