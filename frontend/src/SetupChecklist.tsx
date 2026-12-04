import { useCallback, useEffect, useState } from 'react';
import { api, type Authorize, type Notify } from './api';
import { Icon, type IconName } from './icons';
import { Alert, Button, Field } from './kit';
import { navigate } from './navigation';
import { Dialog } from './overlays';
import { PageHeader, Section, StatusDot } from './ui';

// `GET /api/setup/checklist` (R9 10.2).
export interface Checklist {
  mail_host: string; admin_host: string;
  steps: { cloudflare: boolean; names: boolean; certificate: boolean; records: boolean; relay: boolean; backups: boolean; finished: boolean };
}

export function useChecklist(active: boolean) {
  const [checklist, setChecklist] = useState<Checklist | null>(null);
  const [error, setError] = useState('');
  const load = useCallback(async () => {
    try { setChecklist(await api<Checklist>('/setup/checklist')); setError(''); }
    catch (failure) { if ((failure as Error).name !== 'AbortError') setError((failure as Error).message); }
  }, []);
  useEffect(() => { if (active) void load(); }, [active, load]);
  return { checklist, setChecklist, error, load };
}

interface Step { key: string; icon: IconName; title: string; done: boolean; optional?: boolean; action?: { label: string; run: () => void; disabled?: boolean } }

// The steps after the setup form, each with its state and one action (R9 10.2).
export function SetupChecklist({ authorize, notify }: { authorize: Authorize; notify: Notify }) {
  const { checklist, setChecklist, error, load } = useChecklist(true);
  const [busy, setBusy] = useState('');
  const [backup, setBackup] = useState(false);
  const [finished, setFinished] = useState(false);
  function act(key: string, path: string, message: string) {
    authorize(async () => {
      setBusy(key);
      try { setChecklist(await api<Checklist>(path, {})); notify(message); }
      finally { setBusy(''); }
    });
  }
  function finish() {
    authorize(async () => {
      setBusy('finish');
      try { await api('/setup/finish', {}); setFinished(true); }
      finally { setBusy(''); }
    });
  }
  if (!checklist) return error ? <Alert tone="error" action={<Button small onClick={() => { void load(); }}>Retry</Button>}>{error}</Alert> : null;
  const { steps } = checklist;
  const list: Step[] = [
    { key: 'owner', icon: 'ShieldOutlined', title: 'Owner account', done: true },
    { key: 'cloudflare', icon: 'CloudOutlined', title: 'Cloudflare DNS', done: steps.cloudflare, action: { label: 'Open Cloudflare DNS', run: () => navigate('/settings?tab=cloudflare') } },
    { key: 'names', icon: 'LanguageRounded', title: `Names: ${checklist.mail_host}, ${checklist.admin_host}`, done: steps.names, action: { label: 'Point Names Here', run: () => act('names', '/setup/names', 'Names point at this server'), disabled: !steps.cloudflare } },
    { key: 'certificate', icon: 'LockOutlined', title: 'Certificate', done: steps.certificate, action: { label: 'Issue Certificate', run: () => act('certificate', '/setup/certificate', 'Certificate issued'), disabled: !steps.cloudflare } },
    { key: 'records', icon: 'MailOutlineRounded', title: 'Mail records', done: steps.records, action: { label: 'Publish Records', run: () => act('records', '/setup/records', 'Mail records published'), disabled: !steps.cloudflare } },
    { key: 'relay', icon: 'SendOutlined', title: 'Outgoing mail provider (Brevo)', done: steps.relay, action: { label: 'Open Outgoing Mail Provider', run: () => navigate('/settings?tab=outgoing') } },
    { key: 'backups', icon: 'BackupOutlined', title: 'Backups', done: steps.backups, optional: true, action: { label: steps.backups ? 'Change Backups' : 'Set Up Backups', run: () => setBackup(true) } },
  ];
  const canFinish = steps.names && steps.certificate && !steps.finished;
  return <div className="stack" style={{ ['--gap' as string]: '24px' }}>
    <PageHeader title="Setup"/>
    {finished || steps.finished
      ? <Alert tone="success">Setup is finished. The server restarts; continue at <strong className="keep-case">https://{checklist.mail_host}</strong>.</Alert>
      : <Section title="Steps">
        <ul className="automatic-services">{list.map(step => <li key={step.key}>
          <Icon name={step.icon} size={20} className="tone-text-neutral"/>
          <span className="automatic-service keep-case">{step.title}</span>
          <StatusDot tone={step.done ? 'success' : step.optional ? 'neutral' : 'warning'} label={step.done ? 'Done' : step.optional ? 'Optional' : 'To do'}/>
          <span className="grow"/>
          {step.action && <Button small disabled={!!busy || step.action.disabled} onClick={step.action.run}>{busy === step.key ? 'Working…' : step.action.label}</Button>}
        </li>)}</ul>
      </Section>}
    {!steps.backups && !steps.finished && <Alert tone="warning">No backups yet: mail is lost if the server is.</Alert>}
    {!finished && !steps.finished && <div className="row">
      <Button kind="primary" disabled={!canFinish || !!busy} onClick={finish}>{busy === 'finish' ? 'Finishing…' : 'Finish Setup'}</Button>
      <span className="muted small">{canFinish ? 'Turns off access by IP address' : 'Needs the names and the certificate first'}</span>
    </div>}
    {backup && <BackupDialog onClose={() => setBackup(false)} onSaved={value => { setChecklist(value); setBackup(false); notify('Backups saved'); }} authorize={authorize}/>}
  </div>;
}

function BackupDialog({ onClose, onSaved, authorize }: { onClose: () => void; onSaved: (checklist: Checklist) => void; authorize: Authorize }) {
  const [endpoint, setEndpoint] = useState('');
  const [bucket, setBucket] = useState('');
  const [prefix, setPrefix] = useState('native/');
  const [password, setPassword] = useState('');
  const [keyId, setKeyId] = useState('');
  const [secret, setSecret] = useState('');
  const [busy, setBusy] = useState(false);
  const ready = !!endpoint.trim() && !!bucket.trim() && password.length >= 16 && !!keyId.trim() && !!secret.trim();
  function save() {
    authorize(async () => {
      setBusy(true);
      try { onSaved(await api<Checklist>('/settings/backup', { endpoint, bucket, prefix, password, key_id: keyId, secret }, 'PUT')); }
      finally { setBusy(false); }
    });
  }
  return <Dialog title="Backups" titleId="backup-title" onClose={busy ? undefined : onClose}
    actions={<><Button kind="quiet" disabled={busy} onClick={onClose}>Cancel</Button><Button kind="primary" disabled={busy || !ready} onClick={save}>Save Backups</Button></>}>
    <div className="stack" style={{ ['--gap' as string]: '16px' }}>
      <Field label="R2 endpoint" value={endpoint} onChange={setEndpoint} placeholder="<account>.r2.cloudflarestorage.com" autoFocus/>
      <Field label="Bucket" value={bucket} onChange={setBucket}/>
      <Field label="Folder" value={prefix} onChange={setPrefix} hint="Backups stay inside this folder of the bucket"/>
      <Field label="R2 access key ID" value={keyId} onChange={setKeyId} autoComplete="off"/>
      <Field label="R2 secret access key" type="password" value={secret} onChange={setSecret} autoComplete="new-password"/>
      <Field label="Backup password" type="password" value={password} onChange={setPassword} autoComplete="new-password"
        hint="At least 16 characters. Write it down: without it the backups cannot be opened"/>
    </div>
  </Dialog>;
}
