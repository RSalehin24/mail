import { useState } from 'react';
import { DomainChecks, hasFailure } from './DomainChecks';
import { DomainRecords } from './DomainRecords';
import type { MailDomain } from './domains';
import { Icon } from './icons';
import { Button, Chip, IconButton } from './kit';
import { Tooltip } from './overlays';
import { StatusBadge } from './ui';

interface Props { domain: MailDomain; checking: boolean; openRecords: boolean; onCheck: () => void; onDelete: () => void }

// One domain: name and state, the check strip, actions, and the records to add when a check fails.
export function DomainRow({ domain, checking, openRecords, onCheck, onDelete }: Props) {
  const failing = hasFailure(domain.checks);
  const [open, setOpen] = useState(openRecords);
  const inUse = domain.mailboxes > 0;
  return <section className="panel stack" aria-label={domain.name} style={{ ['--gap' as string]: '12px' }}>
    <div className="row">
      <Icon name="LanguageRounded" size={20} className="tone-text-neutral"/>
      <h3 className="keep-case" style={{ overflowWrap: 'anywhere' }}>{domain.name}</h3>
      {domain.primary && <Chip label="Primary" solid/>}
      <StatusBadge tone={domain.state === 'active' ? 'success' : 'warning'} label={domain.state === 'active' ? 'Active' : 'Pending'}/>
      <Tooltip title="Mailboxes on this domain"><span tabIndex={0} role="img" aria-label={`${domain.mailboxes} mailboxes`} className="status help">
        <Icon name="MailOutlineRounded" size={18} className="tone-text-neutral"/><span aria-hidden>{domain.mailboxes}</span>
      </span></Tooltip>
      <span className="grow"/>
      <IconButton label={`Check Again ${domain.name}`} hint="Check Again" icon="RefreshRounded" busy={checking} disabled={checking} onClick={onCheck}/>
      {!domain.primary && <IconButton label={`Delete Domain ${domain.name}`} hint={inUse ? 'Delete its mailboxes first' : 'Delete Domain'} icon="DeleteOutlineRounded" danger disabled={inUse} onClick={onDelete}/>}
    </div>
    <DomainChecks checks={domain.checks}/>
    {failing && <div>
      <Button kind="quiet" small onClick={() => setOpen(value => !value)} aria-expanded={open} end={open ? 'ExpandLessRounded' : 'ExpandMoreRounded'}>Records To Add</Button>
      {open && <DomainRecords records={domain.records}/>}
    </div>}
  </section>;
}
