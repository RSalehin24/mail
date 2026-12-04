import { useState } from 'react';
import { Alert, Button, Field } from './kit';
import { Dialog } from './overlays';
import { existingLabels, fullDomain, validDomainLabel, type DomainList } from './domains';

export function AddDomainDialog({ list, busy, onAdd, onClose }: { list: DomainList; busy: boolean; onAdd: (name: string) => void; onClose: () => void }) {
  const [label, setLabel] = useState('');
  const valid = validDomainLabel(label, list.reserved_labels, existingLabels(list));
  const name = fullDomain(label, list.primary);
  return <Dialog title="Add Domain" titleId="add-domain-title" onClose={onClose}
    actions={<><Button kind="quiet" onClick={onClose}>Cancel</Button><Button kind="primary" disabled={!valid || busy} onClick={() => onAdd(name)}>Add Domain</Button></>}>
    <div className="stack" style={{ ['--gap' as string]: '12px' }}>
      <Field label="Subdomain" value={label} autoComplete="off" onChange={value => setLabel(value.toLowerCase())} error={label !== '' && !valid}
        hint={label !== '' && !valid ? 'Letters, digits and hyphens; not reserved or already added.' : undefined} end={<span className="keep-case">.{list.primary}</span>}/>
      {label && <p className="keep-case muted" aria-label="Preview">{name}</p>}
    </div>
  </Dialog>;
}

export function DeleteDomainDialog({ name, busy, onDelete, onClose }: { name: string; busy: boolean; onDelete: () => void; onClose: () => void }) {
  const [confirmation, setConfirmation] = useState('');
  return <Dialog title={`Delete ${name}`} titleId="delete-domain-title" titleClassName="keep-case" onClose={onClose}
    actions={<><Button kind="quiet" onClick={onClose}>Cancel</Button><Button kind="danger" disabled={confirmation !== name || busy} onClick={onDelete}>Delete Domain</Button></>}>
    <div className="stack">
      <Alert tone="warning">Mail to this domain will be refused. Its DNS records stay until you remove them.</Alert>
      <Field label="Type the domain name to confirm" value={confirmation} autoComplete="off" onChange={setConfirmation}/>
    </div>
  </Dialog>;
}
