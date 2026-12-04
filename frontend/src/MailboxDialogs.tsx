import { useCallback, useEffect, useState } from 'react';
import { Alert, Box, Button, Checkbox, Dialog, DialogActions, DialogContent, DialogTitle,
  FormControlLabel, MenuItem, Paper, Stack, Tab, Tabs, TextField, Typography } from '@mui/material';
import ContentCopyOutlined from '@mui/icons-material/ContentCopyOutlined';
import { ApiError, api, cached, generatePassword, validMailboxPassword, type Authorize, type Mailbox,
  type Notify, type Outcome } from './api';
import { domainChoices, type DomainList } from './domains';
import AddCircleOutlineRounded from '@mui/icons-material/AddCircleOutlineRounded';
import KeyRounded from '@mui/icons-material/KeyRounded';
import LoginRounded from '@mui/icons-material/LoginRounded';
import SendRounded from '@mui/icons-material/SendRounded';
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
  return <Dialog open fullWidth maxWidth="sm" onClose={busy ? undefined : onClose} aria-labelledby="mailbox-dialog-title">
    <DialogTitle id="mailbox-dialog-title">{mode === 'create' ? 'Create a mailbox' : 'Reset mailbox password'}</DialogTitle>
    <DialogContent><Stack spacing={2.5} sx={{ pt: 1 }}>
      {error && <Alert severity="warning">{error}</Alert>}
      {mode === 'reset' && <Alert severity="info">{mailbox?.email}<br/>This changes future IMAP and SMTP logins. Existing sessions may remain active. Ask the operator for immediate disconnection if needed.</Alert>}
      {mode === 'create' && <>
        <Stack direction={{ xs: 'column', sm: 'row' }} spacing={1.5}>
          <TextField label="Username prefix" value={local} onChange={event => setLocal(event.target.value.toLowerCase())} helperText={`${local || 'name'}@${domains.chosen || '…'}`} disabled={busy || uncertain} sx={{ flex: 1 }}/>
          <TextField select label="Domain" value={domains.chosen} onChange={event => domains.choose(event.target.value)} disabled={busy || uncertain || !domains.choices.length} sx={{ flex: 1 }}>
            {domains.choices.map(choice => <MenuItem key={choice.name} value={choice.name} className="keep-case">{choice.label}</MenuItem>)}
          </TextField>
        </Stack>
        {domains.error && <Alert severity="error" action={<Button onClick={domains.reload}>Retry</Button>}>{domains.error}</Alert>}
        {domains.pending && <Alert severity="warning">This domain is not ready yet: its DNS records are incomplete, so mail may not arrive.</Alert>}
        {domains.pending && <FormControlLabel control={<Checkbox checked={domains.override} onChange={event => domains.setOverride(event.target.checked)}/>} label="Create anyway"/>}
        <TextField label="Display name" value={displayName} onChange={event => setDisplayName(event.target.value)} disabled={busy || uncertain}/>
        <TextField label="Notes / purpose" multiline minRows={2} value={notes} onChange={event => setNotes(event.target.value)} disabled={busy || uncertain}/>
      </>}
      <TextField label="Mailbox password" type={visible ? 'text' : 'password'} autoComplete="new-password" value={password}
        disabled={busy || uncertain} onChange={event => setPassword(event.target.value)}
        helperText="At least 16 characters, at most 72 UTF-8 bytes. Spaces are preserved."/>
      <Stack direction="row" spacing={1}><Button variant="outlined" onClick={() => { setPassword(generatePassword()); setVisible(true); }} disabled={busy || uncertain}>Generate 24-character password</Button>
        <Button variant="outlined" startIcon={<ContentCopyOutlined/>} disabled={!password} onClick={async () => { await navigator.clipboard.writeText(password); notify('Password copied'); }}>Copy</Button></Stack>
      <FormControlLabel control={<Checkbox checked={visible} onChange={event => setVisible(event.target.checked)}/>} label="Show password for this flow"/>
      {uncertain && <Typography variant="body2">Keep operation ID {identifier}. Reconcile the recorded outcome with the operator before trying another mutation.</Typography>}
    </Stack></DialogContent>
    <DialogActions><Button onClick={onClose} disabled={busy}>Close</Button><Button variant="contained"
      disabled={busy || uncertain || !validMailboxPassword(password) || (mode === 'create' && (!local || !domains.chosen || (domains.pending && !domains.override)))}
      onClick={() => mode === 'reset' ? authorize(submit) : void submit()}>{mode === 'create' ? 'Create mailbox' : 'Reset password'}</Button></DialogActions>
  </Dialog>;
}

// The Domain select of the Create Mailbox dialog: primary preselected, a pending domain needs "Create anyway".
function useDomainChoice(enabled: boolean) {
  const [list, setList] = useState<DomainList | null>(() => cached<DomainList>('/domains') ?? null);
  const [picked, setPicked] = useState('');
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
const clients = ['Apple Mail', 'Gmail', 'Thunderbird / Outlook', 'Nextcloud', 'Raw details'];
const FIELD_LABELS: Record<string, string> = { host: 'Server', port: 'Port', security: 'Security', username: 'Username' };
const CLIENT_HINTS = [
  'In Mail settings, add an Other Mail Account. Enter the incoming and outgoing settings separately.',
  'Choose Other (IMAP) in the Gmail app. For Gmail web “Send As”, use the outgoing SMTP details and mailbox password. Gmail web saves its own sent copy in Gmail; use an IMAP client to save to this server’s Sent folder.',
  'Choose manual setup, IMAP for incoming mail, and the outgoing SMTP settings below.',
  'In Nextcloud Mail, use manual configuration and use the same mailbox credentials for IMAP and SMTP.',
  'Use these values in any IMAP client with separate incoming and outgoing authentication.',
];

export function ClientConfig({ mailbox, onClose, embedded = false }: Common & { mailbox: Mailbox; embedded?: boolean }) {
  const [configuration, setConfiguration] = useState<{ incoming: Connection; outgoing: Connection } | null>(null);
  const [tab, setTab] = useState(0);
  const [error, setError] = useState('');
  useEffect(() => {
    let active = true;
    void api<{ incoming: Connection; outgoing: Connection }>(`/accounts/${encodeURIComponent(mailbox.email)}/config`)
      .then(value => { if (active) setConfiguration(value); })
      .catch(failure => { if (active) setError((failure as Error).message); });
    return () => { active = false; };
  }, [mailbox.email]);
  const body = <Stack spacing={2.5}>
        {error && <Alert severity="error">{error}</Alert>}
        <Tabs value={tab} onChange={(_, value: number) => setTab(value)} variant="scrollable" scrollButtons="auto" aria-label="Mail client">{clients.map(client => <Tab label={client} key={client}/>)}</Tabs>
        <Paper variant="outlined" sx={{ p: 2, bgcolor: 'var(--surface-low)' }}><NoteList notes={[{ icon: <AddCircleOutlineRounded fontSize="small"/>, label: 'Setup', text: CLIENT_HINTS[tab] }]}/></Paper>
        {configuration && <Box className="client-pair">{(['incoming', 'outgoing'] as const).map(direction => <Section key={direction} title={direction === 'incoming' ? 'Incoming · IMAP' : 'Outgoing · SMTP'}>
          {Object.entries(configuration[direction]).map(([key, value]) => key === 'password'
            ? <CopyRow key={key} label="Password" value="Your mailbox password"/>
            : <CopyRow key={key} label={FIELD_LABELS[key] ?? key} value={String(value)} copyLabel={`Copy ${direction} ${key}`}/>)}
        </Section>)}</Box>}
        <Disclosure title="Good to know">
          <NoteList notes={[
            { icon: <LoginRounded fontSize="small"/>, label: 'Sign in', text: `Use ${mailbox.email} and your mailbox password for both IMAP and SMTP. The From address must match this mailbox.` },
            { icon: <KeyRounded fontSize="small"/>, label: 'Password', text: 'Stored password hashes cannot be recovered. Use your known password, or change it.' },
            { icon: <SendRounded fontSize="small"/>, label: 'Sent mail', text: 'Turn on saving sent messages to the server IMAP Sent folder; Maddy does not create a copy itself. “Sent” means accepted into Maddy’s queue, not delivered.' },
          ]}/>
        </Disclosure>
  </Stack>;
  return embedded ? body : <Dialog open fullWidth maxWidth="md" onClose={onClose} aria-labelledby="client-title">
    <DialogTitle id="client-title" className="keep-case">Connect {mailbox.email}</DialogTitle><DialogContent>{body}</DialogContent><DialogActions><Button onClick={onClose}>Close</Button></DialogActions>
  </Dialog>;
}
