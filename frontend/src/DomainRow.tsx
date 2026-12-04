import { useState } from 'react';
import { Box, Button, Chip, CircularProgress, Collapse, IconButton, Paper, Stack, Tooltip, Typography } from '@mui/material';
import DeleteOutlineRounded from '@mui/icons-material/DeleteOutlineRounded';
import ExpandLessRounded from '@mui/icons-material/ExpandLessRounded';
import ExpandMoreRounded from '@mui/icons-material/ExpandMoreRounded';
import LanguageRounded from '@mui/icons-material/LanguageRounded';
import MailOutlineRounded from '@mui/icons-material/MailOutlineRounded';
import RefreshRounded from '@mui/icons-material/RefreshRounded';
import { DomainChecks, hasFailure } from './DomainChecks';
import { DomainRecords } from './DomainRecords';
import type { MailDomain } from './domains';
import { StatusBadge } from './ui';

interface Props { domain: MailDomain; checking: boolean; openRecords: boolean; onCheck: () => void; onDelete: () => void }

function DeleteAction({ domain, onDelete }: Pick<Props, 'domain' | 'onDelete'>) {
  const inUse = domain.mailboxes > 0;
  return <Tooltip title={inUse ? 'Delete its mailboxes first' : 'Delete Domain'}>
    <span tabIndex={inUse ? 0 : undefined}><IconButton aria-label={`Delete Domain ${domain.name}`} color="error" disabled={inUse} onClick={onDelete}><DeleteOutlineRounded/></IconButton></span>
  </Tooltip>;
}

// One domain: name and state, the check strip, actions, and the records to add when a check fails.
export function DomainRow({ domain, checking, openRecords, onCheck, onDelete }: Props) {
  const failing = hasFailure(domain.checks);
  const [open, setOpen] = useState(openRecords);
  return <Paper variant="outlined" component="section" aria-label={domain.name} sx={{ p: { xs: 2, sm: 2.5 }, minWidth: 0 }}><Stack spacing={1.5}>
    <Stack direction="row" sx={{ alignItems: 'center', gap: 1, flexWrap: 'wrap' }}>
      <LanguageRounded fontSize="small" sx={{ color: 'text.secondary' }}/>
      <Typography component="h3" variant="subtitle1" className="keep-case" sx={{ fontWeight: 500, overflowWrap: 'anywhere', minWidth: 0 }}>{domain.name}</Typography>
      {domain.primary && <Chip size="small" label="Primary"/>}
      <StatusBadge tone={domain.state === 'active' ? 'success' : 'warning'} label={domain.state === 'active' ? 'Active' : 'Pending'}/>
      <Tooltip title="Mailboxes on this domain"><Box tabIndex={0} role="img" aria-label={`${domain.mailboxes} mailboxes`} sx={{ display: 'inline-flex', alignItems: 'center', gap: 0.5, cursor: 'help' }}>
        <MailOutlineRounded sx={{ fontSize: 18, color: 'text.secondary' }}/><Typography variant="body2" component="span" aria-hidden>{domain.mailboxes}</Typography>
      </Box></Tooltip>
      <Box sx={{ flex: 1 }}/>
      <Tooltip title="Check Again"><span><IconButton aria-label={`Check Again ${domain.name}`} disabled={checking} onClick={onCheck}>
        {checking ? <CircularProgress size={20} aria-label="Checking"/> : <RefreshRounded/>}</IconButton></span></Tooltip>
      {!domain.primary && <DeleteAction domain={domain} onDelete={onDelete}/>}
    </Stack>
    <DomainChecks checks={domain.checks}/>
    {failing && <Box>
      <Button size="small" onClick={() => setOpen(value => !value)} aria-expanded={open} endIcon={open ? <ExpandLessRounded/> : <ExpandMoreRounded/>}>Records To Add</Button>
      <Collapse in={open} unmountOnExit><DomainRecords records={domain.records}/></Collapse>
    </Box>}
  </Stack></Paper>;
}
