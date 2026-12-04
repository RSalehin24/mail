import { useState } from 'react';
import { Alert, Button, Stack, Typography } from '@mui/material';
import AddRounded from '@mui/icons-material/AddRounded';
import type { Authorize, Notify } from './api';
import { AddDomainDialog, DeleteDomainDialog } from './DomainDialogs';
import { DomainRow } from './DomainRow';
import { LoadingState } from './PageState';
import { useDomains } from './useDomains';

// Settings > Domains: the primary domain and its subdomains with their DNS checks (01 section 5.1).
export function DomainSettings({ authorize, notify }: { authorize: Authorize; notify: Notify }) {
  const domains = useDomains(authorize, notify);
  const [adding, setAdding] = useState(false);
  const [deleting, setDeleting] = useState('');
  const [added, setAdded] = useState('');
  const { list } = domains;
  return <Stack spacing={2}>
    <Stack direction="row" sx={{ justifyContent: 'space-between', alignItems: 'center', gap: 2, flexWrap: 'wrap' }}>
      <Typography variant="h6" component="h2">Domains</Typography>
      <Button variant="contained" startIcon={<AddRounded/>} disabled={!list} onClick={() => setAdding(true)}>Add Domain</Button>
    </Stack>
    {domains.error && <Alert severity="error" action={<Button onClick={() => { void domains.load(); }}>Retry</Button>}>{domains.error}</Alert>}
    {!list && !domains.error && <LoadingState label="Loading domains…"/>}
    {list?.domains.map(domain => <DomainRow key={domain.name} domain={domain} checking={domains.checking.includes(domain.name)}
      openRecords={domain.name === added} onCheck={() => { void domains.check(domain.name); }} onDelete={() => setDeleting(domain.name)}/>)}
    {adding && list && <AddDomainDialog list={list} busy={domains.busy} onClose={() => setAdding(false)}
      onAdd={name => domains.add(name, () => { setAdding(false); setAdded(name); })}/>}
    {deleting && <DeleteDomainDialog name={deleting} busy={domains.busy} onClose={() => setDeleting('')}
      onDelete={() => domains.remove(deleting, () => setDeleting(''))}/>}
  </Stack>;
}
