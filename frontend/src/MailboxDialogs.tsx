import { useCallback, useEffect, useState } from 'react';
import { ApiError, api, cached, generatePassword, validMailboxPassword, type Authorize, type Mailbox,
  type Notify, type Outcome } from './api';
import { domainChoices, type DomainList } from './domains';
import { Alert, Button, Checkbox, Field, SelectField, Tabs } from './kit';
import { Dialog } from './overlays';
import { useDomainScope } from './domainScope';
import { CopyRow, Disclosure, NoteList, Section } from './ui';

interface Common { onClose: () => void; onChanged: () => void; notify: Notify; authorize: Authorize }

export function PasswordDialog({ mode, mailbox, onClose, onChanged, notify, authorize }:
  Common & { mode: 'create' | 'reset'; mailbox?: Mailbox }) {
  const [local, setLocal] = useState('');
  const [displayName, setDisplayName] = useState('');
  const [notes, setNotes] = useState('');
  const [password, setPassword] = useState('');
  const [visible, setVisible] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [identifier] = useState(() => crypto.randomUUID());
  const [uncertain, setUncertain] = useState(false);
  const domains = useDomainChoice(mode === 'create');
  async function submit() {
    setBusy(true); setError('');
    try {
      const result = mode === 'create' ? await api<Outcome>('/accounts/create', {
        request_id: identifier, email: `${local}@${domains.chosen}`, password, display_name: displayName, notes,
        ...(domains.pending ? { allow_pending_domain: true } : {}),
      }) : await api<Outcome>(`/accounts/${encodeURIComponent(mailbox!.email)}/password`, { request_id: identifier, password });
      if (result.state !== 'complete') { setUncertain(true); setError(`${result.warning || 'Reconciliation required.'} Operation ${identifier}`); }
      else { notify(mode === 'create' ? 'Mailbox created. Authorize its sender in Brevo before sending.' : 'Password changed. Existing IMAP sessions may remain active.'); onChanged(); onClose(); }
    } catch (failure) {
      if (failure instanceof ApiError && ['recent_authentication_required', 'password_confirmation_required'].includes(failure.code)) throw failure;
      setError((failure as Error).message);
      // A 4xx is a definite refusal: nothing happened, so the form stays usable; anything else may have.
      const refused = failure instanceof ApiError && failure.status >= 400 && failure.status < 500;
      if (!refused) setUncertain(true);
      if (failure instanceof ApiError && failure.code === 'domain_not_active') domains.reload();
    }
    finally { setBusy(false); }
  }
  const locked = busy || uncertain;
  const ready = validMailboxPassword(password) && (mode === 'reset' || (!!local && !!domains.chosen && (!domains.pending || domains.override)));
  const actions = <><Button kind="quiet" onClick={onClose} disabled={busy}>Close</Button>
    <Button kind="primary" disabled={locked || !ready} onClick={() => mode === 'reset' ? authorize(submit) : void submit()}>{mode === 'create' ? 'Create mailbox' : 'Reset password'}</Button></>;
  return <Dialog title={mode === 'create' ? 'Create a mailbox' : 'Reset mailbox password'} titleId="mailbox-dialog-title" onClose={busy ? undefined : onClose} actions={actions}>
    <div className="stack" style={{ ['--gap' as string]: '20px' }}>
      {error && <Alert tone="warning">{error}</Alert>}
      {mode === 'reset' && <Alert><span className="keep-case" style={{ fontWeight: 500 }}>{mailbox?.email}</span><br/>Changes future IMAP and SMTP sign-ins; open sessions may stay connected.</Alert>}
      {mode === 'create' && <>
        <div className="row" style={{ alignItems: 'flex-start', ['--gap' as string]: '12px' }}>
          <Field className="grow" label="Username prefix" value={local} onChange={value => setLocal(value.toLowerCase())} hint={`${local || 'name'}@${domains.chosen || '…'}`} disabled={locked}/>
          <SelectField className="grow" label="Domain" value={domains.chosen} onChange={domains.choose} disabled={locked || !domains.choices.length}
            options={domains.choices.map(choice => ({ value: choice.name, label: choice.label }))}/>
        </div>
        {domains.error && <Alert tone="error" action={<Button small onClick={domains.reload}>Retry</Button>}>{domains.error}</Alert>}
        {domains.pending && <Alert tone="warning">This domain is not ready yet: its DNS records are incomplete, so mail may not arrive.</Alert>}
        {domains.pending && <Checkbox checked={domains.override} onChange={domains.setOverride} label="Create anyway"/>}
        <Field label="Display name" value={displayName} onChange={setDisplayName} disabled={locked}/>
        <Field label="Notes / purpose" multiline={2} value={notes} onChange={setNotes} disabled={locked}/>
      </>}
      <Field label="Mailbox password" type={visible ? 'text' : 'password'} autoComplete="new-password" value={password} disabled={locked} onChange={setPassword}
        hint="16 or more characters, at most 72 bytes"/>
      <div className="row">
        <Button onClick={() => { setPassword(generatePassword()); setVisible(true); }} disabled={locked}>Generate 24-character password</Button>
        <Button icon="ContentCopyOutlined" disabled={!password} onClick={async () => { await navigator.clipboard.writeText(password); notify('Password copied'); }}>Copy</Button>
      </div>
      <Checkbox checked={visible} onChange={setVisible} label="Show password for this flow"/>
      {uncertain && <Alert tone="warning">Keep operation ID {identifier} and check its outcome before trying again.</Alert>}
    </div>
  </Dialog>;
}

// The Domain select of the Create Mailbox dialog: the top-bar domain (or the primary) preselected, a pending domain needs "Create anyway".
function useDomainChoice(enabled: boolean) {
  const [list, setList] = useState<DomainList | null>(() => cached<DomainList>('/domains') ?? null);
  const scope = useDomainScope();
  const [picked, setPicked] = useState(scope.domain);
  const [override, setOverride] = useState(false);
  const [error, setError] = useState('');
  const reload = useCallback(() => {
    setError('');
    void api<DomainList>('/domains').then(setList).catch(failure => setError((failure as Error).message));
  }, []);
  useEffect(() => { if (enabled) reload(); }, [enabled, reload]);
  const choices = list ? domainChoices(list) : [];
  // A picked domain that has since been removed falls back to the primary.
  const chosen = choices.some(choice => choice.name === picked) ? picked : list?.primary ?? '';
  const pending = !!choices.find(choice => choice.name === chosen)?.pending;
  return { choices, chosen, pending, override, setOverride, error, reload, choose: (name: string) => { setPicked(name); setOverride(false); } };
}

type Connection = { host: string; port: number; security: string; username: string; password: string };
const CLIENTS = ['Apple Mail', 'Gmail', 'Thunderbird / Outlook', 'Nextcloud', 'Raw details'];
const FIELD_LABELS: Record<string, string> = { host: 'Server', port: 'Port', security: 'Security', username: 'Username' };
const CLIENT_HINTS = [
  'Add an Other Mail Account; enter incoming and outgoing settings separately.',
  'Choose Other (IMAP). For Gmail web “Send As”, use the outgoing settings and the mailbox password.',
  'Manual setup: IMAP for incoming mail, SMTP below for outgoing.',
  'Manual configuration, the same mailbox sign-in for IMAP and SMTP.',
  'These values work in any IMAP client.',
];

export function ClientConfig({ mailbox, onClose, embedded = false }: Common & { mailbox: Mailbox; embedded?: boolean }) {
  const [configuration, setConfiguration] = useState<{ incoming: Connection; outgoing: Connection } | null>(null);
  const [tab, setTab] = useState(CLIENTS[0]);
  const [error, setError] = useState('');
  useEffect(() => {
    let active = true;
    void api<{ incoming: Connection; outgoing: Connection }>(`/accounts/${encodeURIComponent(mailbox.email)}/config`)
      .then(value => { if (active) setConfiguration(value); })
      .catch(failure => { if (active) setError((failure as Error).message); });
    return () => { active = false; };
  }, [mailbox.email]);
  const body = <div className="stack" style={{ ['--gap' as string]: '20px' }}>
    {error && <Alert tone="error">{error}</Alert>}
    <Tabs value={tab} onChange={setTab} items={CLIENTS.map(client => ({ value: client, label: client }))} label="Mail client"/>
    <div className="panel" style={{ padding: 16, background: 'var(--surface-low)' }}><NoteList notes={[{ icon: 'AddCircleOutlineRounded', label: 'Setup', text: CLIENT_HINTS[CLIENTS.indexOf(tab)] }]}/></div>
    {configuration && <div className="client-pair">{(['incoming', 'outgoing'] as const).map(direction => <Section key={direction} title={direction === 'incoming' ? 'Incoming · IMAP' : 'Outgoing · SMTP'}>
      {Object.entries(configuration[direction]).map(([key, value]) => key === 'password'
        ? <CopyRow key={key} label="Password" value="Your mailbox password"/>
        : <CopyRow key={key} label={FIELD_LABELS[key] ?? key} value={String(value)} copyLabel={`Copy ${direction} ${key}`}/>)}
    </Section>)}</div>}
    <Disclosure title="Good to know">
      <NoteList notes={[
        { icon: 'LoginRounded', label: 'Sign in', text: `${mailbox.email} and its password, for both IMAP and SMTP. The From address must match.` },
        { icon: 'KeyRounded', label: 'Password', text: 'Stored passwords cannot be shown again; change it if it is lost.' },
        { icon: 'SendRounded', label: 'Sent mail', text: 'Turn on saving sent messages to the IMAP Sent folder; the server does not copy them itself.' },
      ]}/>
    </Disclosure>
  </div>;
  return embedded ? body : <Dialog title={`Connect ${mailbox.email}`} titleId="client-title" titleClassName="keep-case" size="wide" onClose={onClose} actions={<Button onClick={onClose}>Close</Button>}>{body}</Dialog>;
}
