import { useMemo, useState, type ReactNode } from 'react';
import { change, type Label, type Mailbox, type Source } from './api';
import { folderIcon, folderName, labelColor, labelTags, sortedFolders, unreadCount } from './people';
import { sameSource } from './route';
import { Icon, type IconName } from '../icons';
import { Alert, Button, Field, IconButton } from '../kit';
import { Dialog, MenuButton, Tooltip } from '../overlays';

interface SidebarProps {
  mailbox: Mailbox; source: Source | null; onPick: (source: Source) => void; onCompose: () => void;
  onChanged: () => void; notify: (text: string, tone?: 'success' | 'error') => void;
  /** Icons only; `onToggle` switches (only the desktop panel has the switch). */
  compact?: boolean; onToggle?: () => void;
}

export function Sidebar({ mailbox, source, onPick, onCompose, onChanged, notify, compact = false, onToggle }: SidebarProps) {
  const [editing, setEditing] = useState<Label | 'new' | null>(null);
  const tags = useMemo(() => labelTags(mailbox.labels), [mailbox.labels]);
  async function remove(label: Label) {
    try {
      await change(`/labels/${label.id}`, {}, 'DELETE');
      const inbox = mailbox.folders.find(folder => folder.name === 'INBOX');
      if (inbox && sameSource(source, { kind: 'label', id: label.id })) onPick({ kind: 'folder', id: inbox.id });
      onChanged(); notify('Label Deleted');
    }
    catch (failure) { notify((failure as Error).message, 'error'); }
  }
  const entry = (target: Source, props: Omit<EntryProps, 'active' | 'onPick' | 'compact'>) =>
    <NavEntry {...props} compact={compact} active={sameSource(source, target)} onPick={() => onPick(target)}/>;
  return <nav className={compact ? 'wm-nav compact' : 'wm-nav'} aria-label="Folders">
    <div className="wm-nav-top">
      {onToggle && <IconButton label={compact ? 'Expand Folders' : 'Collapse Folders'} icon="MenuOutlined"
        aria-expanded={!compact} onClick={onToggle}/>}
      {compact
        ? <Tooltip title="Compose" placement="right"><button type="button" className="wm-compose-icon" aria-label="Compose" onClick={onCompose}><Icon name="EditOutlined"/></button></Tooltip>
        : <Button kind="primary" icon="EditOutlined" className="grow" onClick={onCompose}>Compose</Button>}
    </div>
    <ul className="wm-nav-list">
      {sortedFolders(mailbox.folders).flatMap(folder => {
        const own = entry({ kind: 'folder', id: folder.id }, { icon: folderIcon(folder), label: folderName(folder), count: folder.unread });
        const item = <li key={folder.id} className="wm-nav-li">{own}</li>;
        if (folder.name !== 'INBOX') return [item];
        return [item, <li key="unread" className="wm-nav-li">
          {entry({ kind: 'unread' }, { icon: 'MarkEmailUnreadOutlined', label: 'Unread', count: unreadCount(mailbox.folders) })}
        </li>];
      })}
    </ul>
    <div className="wm-nav-head">
      {!compact && <span className="small muted">Labels</span>}
      <IconButton small label="New Label" icon="AddRounded" onClick={() => setEditing('new')}/>
    </div>
    <ul className="wm-nav-list">
      {mailbox.labels.map(label => <li key={label.id} className="wm-nav-li">
        {entry({ kind: 'label', id: label.id }, {
          label: label.name, tag: <LabelTag tag={tags.get(label.id) ?? ''} color={labelColor(label.id)}/>,
          menu: compact ? undefined : <MenuButton label={`${label.name} Options`} items={[
            { label: 'Rename', icon: 'EditOutlined', onSelect: () => setEditing(label) },
            { label: 'Delete', icon: 'DeleteOutlined', danger: true, onSelect: () => { void remove(label); } },
          ]}/>,
        })}
      </li>)}
    </ul>
    {editing && <LabelDialog label={editing === 'new' ? null : editing} onClose={() => setEditing(null)}
      onSaved={() => { setEditing(null); onChanged(); }}/>}
  </nav>;
}

/** A label's own mark: its colour and a short tag that no other label shares. */
export function LabelTag({ tag, color }: { tag: string; color: string }) {
  return <span className="wm-tag keep-case" style={{ background: color }} aria-hidden>{tag}</span>;
}

interface EntryProps {
  icon?: IconName; tag?: ReactNode; label: string; count?: number; active: boolean; compact: boolean;
  onPick: () => void; menu?: ReactNode;
}

// Expanded: mark, name, unread count, options. Icons only: the mark with the count as a badge,
// and the full name (and count) on hover and for screen readers.
function NavEntry({ icon, tag, label, count = 0, active, compact, onPick, menu }: EntryProps) {
  const mark = tag ?? (icon && <Icon name={icon}/>);
  const button = <button type="button" className="wm-nav-button keep-case" aria-current={active ? 'page' : undefined} onClick={onPick}>
    {mark}
    <span className={compact ? 'visually-hidden' : 'grow'}>{label}</span>
    {count > 0 && <span className={compact ? 'wm-badge number' : 'wm-count number'} aria-label={`${count} unread`}>{count > 99 && compact ? '99+' : count}</span>}
  </button>;
  return <div className={active ? 'wm-nav-item active' : 'wm-nav-item'}>
    {compact ? <Tooltip title={count > 0 ? `${label} · ${count} unread` : label} placement="right">{button}</Tooltip> : button}
    {menu}
  </div>;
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
