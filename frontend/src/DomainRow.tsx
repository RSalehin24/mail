import { useState } from 'react';
import { DomainChecks, hasFailure } from './DomainChecks';
import { DomainRecords } from './DomainRecords';
import type { MailDomain } from './domains';
import { Icon } from './icons';
import { Button, Chip, IconButton } from './kit';
import { Tooltip } from './overlays';
import { StatusBadge } from './ui';

interface Props { domain: MailDomain; checking: boolean; openRecords: boolean; onCheck: () => void; onDelete: () => void; onRetrySetup: () => void; automatic: boolean }

// The automatic setup in one word; the detail is in the tooltip.
const SETUP: Record<Exclude<MailDomain['setup'], 'manual'>, { tone: 'success' | 'warning' | 'error' | 'neutral'; label: string; hint: string }> = {
  publishing: { tone: 'neutral', label: 'Setting Up', hint: 'Adding its records in Cloudflare and Brevo' },
  authenticating: { tone: 'neutral', label: 'Waiting For Brevo', hint: 'Records added; Brevo checks them every minute' },
  done: { tone: 'success', label: 'Automatic', hint: 'Records added in Cloudflare and the domain authenticated in Brevo' },
  failed: { tone: 'error', label: 'Setup Failed', hint: '' },
};

// One domain: name and state, the check strip, actions, and the records to add when a check fails.
export function DomainRow({ domain, checking, openRecords, onCheck, onDelete, onRetrySetup, automatic }: Props) {
  const failing = hasFailure(domain.checks);
  const [open, setOpen] = useState(openRecords);
  const inUse = domain.mailboxes > 0;
  // Set up in Cloudflare but not in Brevo (no API key): the note says what is left to do.
  const brevoNeeded = domain.setup === 'done' && !!domain.setup_error;
  const setup = domain.primary || domain.setup === 'manual' ? null
    : brevoNeeded ? { tone: 'warning' as const, label: 'Brevo Needed', hint: domain.setup_error } : SETUP[domain.setup];
  // Records to add by hand only while nothing automatic is (or was) working on them.
  const handwork = domain.setup === 'manual' || domain.setup === 'failed' || brevoNeeded;
  return <section className="panel stack" aria-label={domain.name} style={{ ['--gap' as string]: '12px' }}>
    <div className="row">
      <Icon name="LanguageRounded" size={20} className="tone-text-neutral"/>
      <h3 className="keep-case" style={{ overflowWrap: 'anywhere' }}>{domain.name}</h3>
      {domain.primary && <Chip label="Primary" solid/>}
      <StatusBadge tone={domain.state === 'active' ? 'success' : 'warning'} label={domain.state === 'active' ? 'Active' : 'Pending'}/>
      <Tooltip title="Mailboxes on this domain"><span tabIndex={0} role="img" aria-label={`${domain.mailboxes} mailboxes`} className="status help">
        <Icon name="MailOutlineRounded" size={18} className="tone-text-neutral"/><span aria-hidden>{domain.mailboxes}</span>
      </span></Tooltip>
      {setup && <Tooltip title={domain.setup === 'failed' ? domain.setup_error : setup.hint}><span tabIndex={0} className="help"><StatusBadge tone={setup.tone} label={setup.label}/></span></Tooltip>}
      <span className="grow"/>
      {!domain.primary && automatic && (domain.setup === 'failed' || (domain.setup === 'manual' && failing)) && <IconButton label={`Set Up Automatically ${domain.name}`} hint="Set Up Automatically" icon="AddCircleOutlineRounded" onClick={onRetrySetup}/>}
      <IconButton label={`Check Again ${domain.name}`} hint="Check Again" icon="RefreshRounded" busy={checking} disabled={checking} onClick={onCheck}/>
      {!domain.primary && <IconButton label={`Delete Domain ${domain.name}`} hint={inUse ? 'Delete its mailboxes first' : 'Delete Domain'} icon="DeleteOutlineRounded" danger disabled={inUse} onClick={onDelete}/>}
    </div>
    <DomainChecks checks={domain.checks}/>
    {failing && handwork && <div>
      <Button kind="quiet" small onClick={() => setOpen(value => !value)} aria-expanded={open} end={open ? 'ExpandLessRounded' : 'ExpandMoreRounded'}>Records To Add</Button>
      {open && <DomainRecords records={domain.records}/>}
    </div>}
  </section>;
}
