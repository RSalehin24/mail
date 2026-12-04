import { useState } from 'react';
import { Alert, Button, Dialog, DialogActions, DialogContent, DialogTitle, InputAdornment, Stack, TextField, Typography } from '@mui/material';
import { existingLabels, fullDomain, validDomainLabel, type DomainList } from './domains';

export function AddDomainDialog({ list, busy, onAdd, onClose }: { list: DomainList; busy: boolean; onAdd: (name: string) => void; onClose: () => void }) {
  const [label, setLabel] = useState('');
  const valid = validDomainLabel(label, list.reserved_labels, existingLabels(list));
  const name = fullDomain(label, list.primary);
  return <Dialog open fullWidth maxWidth="sm" onClose={onClose} aria-labelledby="add-domain-title">
    <DialogTitle id="add-domain-title">Add Domain</DialogTitle>
    <DialogContent><Stack spacing={1.5} sx={{ pt: 1 }}>
      <TextField label="Subdomain" value={label} autoComplete="off" onChange={event => setLabel(event.target.value.toLowerCase())}
        error={label !== '' && !valid} helperText={label !== '' && !valid ? 'Letters, digits and hyphens; not reserved or already added.' : ' '}
        slotProps={{ input: { endAdornment: <InputAdornment position="end">.{list.primary}</InputAdornment> } }}/>
      {label && <Typography variant="body2" className="keep-case" color="text.secondary" aria-label="Preview">{name}</Typography>}
    </Stack></DialogContent>
    <DialogActions><Button onClick={onClose}>Cancel</Button>
      <Button variant="contained" disabled={!valid || busy} onClick={() => onAdd(name)}>Add Domain</Button></DialogActions>
  </Dialog>;
}

export function DeleteDomainDialog({ name, busy, onDelete, onClose }: { name: string; busy: boolean; onDelete: () => void; onClose: () => void }) {
  const [confirmation, setConfirmation] = useState('');
  return <Dialog open fullWidth maxWidth="sm" onClose={onClose} aria-labelledby="delete-domain-title">
    <DialogTitle id="delete-domain-title" className="keep-case">Delete {name}</DialogTitle>
    <DialogContent><Stack spacing={2} sx={{ pt: 1 }}>
      <Alert severity="warning">Mail to this domain will be refused. Its DNS records stay until you remove them.</Alert>
      <TextField label="Type the domain name to confirm" value={confirmation} autoComplete="off" onChange={event => setConfirmation(event.target.value)}/>
    </Stack></DialogContent>
    <DialogActions><Button onClick={onClose}>Cancel</Button>
      <Button variant="contained" color="error" disabled={confirmation !== name || busy} onClick={onDelete}>Delete Domain</Button></DialogActions>
  </Dialog>;
}
