import { useState } from 'react';
import { Alert, Button } from './kit';
import type { Authorize, Notify } from './api';
import { AddDomainDialog, DeleteDomainDialog } from './DomainDialogs';
import { DomainRow } from './DomainRow';
import { LoadingState } from './PageState';
import { useDomains } from './useDomains';
import { PageHeader } from './ui';
import { AutomaticDns, useDnsStatus } from './AutomaticDns';

// Settings > Domains: the primary domain and its subdomains with their DNS checks (01 section 5.1).
export function DomainSettings({ authorize, notify }: { authorize: Authorize; notify: Notify }) {
  const domains = useDomains(authorize, notify);
  const [adding, setAdding] = useState(false);
  const [deleting, setDeleting] = useState('');
  const [added, setAdded] = useState('');
  const { list } = domains;
  const dns = useDnsStatus();
  return <div className="stack">
    <PageHeader title="Domains" action={<Button kind="primary" icon="AddRounded" disabled={!list} onClick={() => setAdding(true)}>Add Domain</Button>}/>
    {dns.error && <Alert tone="error" action={<Button small onClick={() => { void dns.load(); }}>Retry</Button>}>{dns.error}</Alert>}
    <AutomaticDns status={dns.status} onSaved={() => { void dns.load(); }} authorize={authorize} notify={notify}/>
    {domains.error && <Alert tone="error" action={<Button small onClick={() => { void domains.load(); }}>Retry</Button>}>{domains.error}</Alert>}
    {!list && !domains.error && <LoadingState label="Loading domains…"/>}
    {list?.domains.map(domain => <DomainRow key={domain.name} domain={domain} checking={domains.checking.includes(domain.name)}
      openRecords={domain.name === added} automatic={!!dns.status?.configured} onCheck={() => { void domains.check(domain.name); }} onDelete={() => setDeleting(domain.name)}
      onRetrySetup={() => domains.retrySetup(domain.name)}/>)}
    {adding && list && <AddDomainDialog list={list} busy={domains.busy} onClose={() => setAdding(false)}
      onAdd={name => domains.add(name, () => { setAdding(false); setAdded(name); })}/>}
    {deleting && <DeleteDomainDialog name={deleting} busy={domains.busy} onClose={() => setDeleting('')}
      onDelete={() => domains.remove(deleting, () => setDeleting(''))}/>}
  </div>;
}
