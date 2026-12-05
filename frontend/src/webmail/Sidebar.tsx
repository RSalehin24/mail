import { useState, type ReactNode } from 'react';
import { change, type Label, type Mailbox, type Source } from './api';
import { folderIcon, folderName, sortedFolders } from './people';
import { sameSource } from './route';
import { Icon, type IconName } from '../icons';
import { Alert, Button, Field, IconButton } from '../kit';
import { Dialog, MenuButton } from '../overlays';

interface SidebarProps {
  mailbox: Mailbox; source: Source | null; onPick: (source: Source) => void; onCompose: () => void;
  onChanged: () => void; notify: (text: string, tone?: 'success' | 'error') => void;
}

export function Sidebar({ mailbox, source, onPick, onCompose, onChanged, notify }: SidebarProps) {
  const [editing, setEditing] = useState<Label | 'new' | null>(null);
  async function remove(label: Label) {
    try {
      await change(`/labels/${label.id}`, {}, 'DELETE');
      const inbox = mailbox.folders.find(folder => folder.name === 'INBOX');
      if (inbox && sameSource(source, { kind: 'label', id: label.id })) onPick({ kind: 'folder', id: inbox.id });
      onChanged(); notify('Label Deleted');
    }
    catch (failure) { notify((failure as Error).message, 'error'); }
  }
  return <nav className="wm-nav" aria-label="Folders">
    <Button kind="primary" block icon="EditOutlined" onClick={onCompose}>Compose</Button>
    <ul className="wm-nav-list">
      {sortedFolders(mailbox.folders).map(folder => {
        const target: Source = { kind: 'folder', id: folder.id };
        return <NavEntry key={folder.id} icon={folderIcon(folder)} label={folderName(folder)} count={folder.unread}
          active={sameSource(source, target)} onPick={() => onPick(target)}/>;
      })}
    </ul>
    <div className="wm-nav-head">
      <span className="small muted">Labels</span>
      <IconButton small label="New Label" icon="AddRounded" onClick={() => setEditing('new')}/>
    </div>
    <ul className="wm-nav-list">
      {mailbox.labels.map(label => {
        const target: Source = { kind: 'label', id: label.id };
        return <NavEntry key={label.id} icon="LabelOutlined" label={label.name} active={sameSource(source, target)} onPick={() => onPick(target)}
          menu={<MenuButton label={`${label.name} Options`} items={[
            { label: 'Rename', icon: 'EditOutlined', onSelect: () => setEditing(label) },
            { label: 'Delete', icon: 'DeleteOutlined', danger: true, onSelect: () => { void remove(label); } },
          ]}/>}/>;
      })}
    </ul>
    {editing && <LabelDialog label={editing === 'new' ? null : editing} onClose={() => setEditing(null)}
      onSaved={() => { setEditing(null); onChanged(); }}/>}
  </nav>;
}

function NavEntry({ icon, label, count = 0, active, onPick, menu }: { icon: IconName; label: string; count?: number; active: boolean; onPick: () => void; menu?: ReactNode }) {
  return <li className={active ? 'wm-nav-item active' : 'wm-nav-item'}>
    <button type="button" className="wm-nav-button keep-case" aria-current={active ? 'page' : undefined} onClick={onPick}>
      <Icon name={icon}/><span className="grow">{label}</span>
      {count > 0 && <span className="wm-count number" aria-label={`${count} unread`}>{count}</span>}
    </button>
    {menu}
  </li>;
}

function LabelDialog({ label, onClose, onSaved }: { label: Label | null; onClose: () => void; onSaved: () => void }) {
  const [name, setName] = useState(label?.name ?? '');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  async function save() {
    setBusy(true); setError('');
    try {
      if (label) await change(`/labels/${label.id}`, { name }, 'PATCH');
      else await change('/labels', { name });
      onSaved();
    } catch (failure) { setError((failure as Error).message); }
    finally { setBusy(false); }
  }
  return <Dialog title={label ? 'Rename Label' : 'New Label'} size="narrow" onClose={busy ? undefined : onClose}
    actions={<><Button onClick={onClose} disabled={busy}>Cancel</Button>
      <Button kind="primary" disabled={busy || !name.trim()} onClick={() => { void save(); }}>Save</Button></>}>
    <form className="stack" onSubmit={event => { event.preventDefault(); void save(); }}>
      {error && <Alert tone="error">{error}</Alert>}
      <Field label="Name" value={name} onChange={setName} autoFocus maxLength={64}/>
    </form>
  </Dialog>;
}
