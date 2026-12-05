import { useState } from 'react';
import { change, type Listed, type Mailbox, type Page } from './api';
import { folderName, personName } from './people';
import { formatDate, formatTime } from '../format';
import { Icon } from '../icons';
import { IconButton, Skeleton } from '../kit';
import { MenuButton, Tooltip, type MenuEntry } from '../overlays';

interface ListProps {
  page: Page | null; mailbox: Mailbox; offset: number; size: number; selected: number | null;
  checked: number[]; onCheck: (ids: number[]) => void;
  onOffset: (offset: number) => void; onOpen: (id: number, seen: boolean) => void;
  onChanged: () => void; notify: (text: string, tone?: 'success' | 'error') => void;
}

export function MessageList({ page, mailbox, offset, size, selected, checked, onCheck, onOffset, onOpen, onChanged, notify }: ListProps) {
  if (!page) return <div className="stack wm-pad">{[0, 1, 2, 3].map(key => <Skeleton key={key}/>)}</div>;
  if (!page.items.length) return <div className="wm-empty" aria-label="No Messages"><Icon name="InboxOutlined" size={48}/></div>;
  async function star(item: Listed) {
    try { await change(`/messages/${item.id}`, { starred: !item.starred }, 'PATCH'); onChanged(); }
    catch (failure) { notify((failure as Error).message, 'error'); }
  }
  const toggle = (id: number) => onCheck(checked.includes(id) ? checked.filter(other => other !== id) : [...checked, id]);
  const last = Math.min(offset + size, page.total);
  return <>
    <BulkBar page={page} mailbox={mailbox} checked={checked} onCheck={onCheck} onChanged={onChanged} notify={notify}/>
    <ul className="wm-rows">
      {page.items.map(item => <li key={item.id} className={['wm-row', item.seen ? '' : 'unread', item.id === selected ? 'selected' : '', checked.includes(item.id) ? 'checked' : ''].filter(Boolean).join(' ')}>
        <input type="checkbox" className="wm-check" aria-label={`Select ${item.subject || '(No Subject)'}`}
          checked={checked.includes(item.id)} onChange={() => toggle(item.id)}/>
        <IconButton small label={item.starred ? 'Remove Star' : 'Star'} icon={item.starred ? 'StarRounded' : 'StarBorderRounded'}
          className={item.starred ? 'wm-star on' : 'wm-star'} onClick={() => { void star(item); }}/>
        <button type="button" className="wm-row-open" aria-current={item.id === selected ? 'true' : undefined} onClick={() => onOpen(item.id, item.seen)}>
          <span className="wm-row-top">
            <span className="wm-from keep-case">{personName(item.from)}</span>
            {item.attachments && <Icon name="AttachFileRounded" size={16} label="Attachments"/>}
            <Tooltip title={`${formatDate(item.date)}, ${formatTime(item.date)}`}><span className="wm-date number">{rowDate(item.date)}</span></Tooltip>
          </span>
          <span className="wm-subject keep-case">{item.subject || '(No Subject)'}</span>
          <span className="wm-snippet keep-case">{item.snippet}</span>
        </button>
      </li>)}
    </ul>
    {page.total > size && <div className="wm-paging row nowrap">
      <span className="small muted number">{offset + 1}–{last} of {page.total}</span>
      <IconButton small label="Newer" icon="ChevronLeftRounded" disabled={offset === 0} onClick={() => onOffset(Math.max(0, offset - size))}/>
      <IconButton small label="Older" icon="ChevronRightRounded" disabled={last >= page.total} onClick={() => onOffset(offset + size)}/>
    </div>}
  </>;
}

interface BulkProps {
  page: Page; mailbox: Mailbox; checked: number[]; onCheck: (ids: number[]) => void;
  onChanged: () => void; notify: (text: string, tone?: 'success' | 'error') => void;
}

/** Select All, and what to do with the selected messages: read state, labels, move, delete. */
function BulkBar({ page, mailbox, checked, onCheck, onChanged, notify }: BulkProps) {
  const [busy, setBusy] = useState(false);
  const all = page.items.length > 0 && page.items.every(item => checked.includes(item.id));
  async function apply(request: (id: number) => [string, unknown, string], done: string, clear = false) {
    setBusy(true);
    try {
      for (const id of checked) { const [path, body, method] = request(id); await change(path, body, method); }
      notify(done);
      if (clear) onCheck([]);
    } catch (failure) { notify((failure as Error).message, 'error'); }
    finally { setBusy(false); onChanged(); }
  }
  const count = checked.length;
  const labels: MenuEntry[] = mailbox.labels.map(label => ({
    label: label.name, icon: 'LabelOutlined',
    onSelect: () => { void apply(id => [`/messages/${id}/labels/${label.id}`, {}, 'PUT'], `Labelled ${label.name}`); },
  }));
  const moves: MenuEntry[] = mailbox.folders.map(folder => ({
    label: folderName(folder),
    onSelect: () => { void apply(id => [`/messages/${id}/move`, { folder: folder.id }, 'POST'], `Moved to ${folderName(folder)}`, true); },
  }));
  return <div className="wm-bulk row nowrap" aria-busy={busy || undefined}>
    <input type="checkbox" className="wm-check" aria-label="Select All" checked={all}
      ref={box => { if (box) box.indeterminate = count > 0 && !all; }}
      onChange={() => onCheck(all ? [] : page.items.map(item => item.id))}/>
    {count > 0 ? <>
      <span className="small number">{count} Selected</span>
      <span className="grow"/>
      <IconButton small label="Mark Read" icon="MarkEmailReadOutlined" disabled={busy}
        onClick={() => { void apply(id => [`/messages/${id}`, { seen: true }, 'PATCH'], 'Marked Read'); }}/>
      <IconButton small label="Mark Unread" icon="MarkEmailUnreadOutlined" disabled={busy}
        onClick={() => { void apply(id => [`/messages/${id}`, { seen: false }, 'PATCH'], 'Marked Unread'); }}/>
      {labels.length > 0 && <MenuButton label="Add Label" icon="LabelOutlined" items={labels}/>}
      <MenuButton label="Move To" icon="DriveFileMoveOutlined" items={moves}/>
      <IconButton small danger label="Delete" icon="DeleteOutlined" disabled={busy}
        onClick={() => { void apply(id => [`/messages/${id}`, {}, 'DELETE'], 'Deleted', true); }}/>
      <IconButton small label="Clear Selection" icon="CloseRounded" onClick={() => onCheck([])}/>
    </> : <span className="small muted">Select All</span>}
  </div>;
}

/** Today's mail by its time, older mail by its date. */
function rowDate(date: number): string {
  const day = formatDate(date);
  return day === 'Today' ? formatTime(date) : day;
}
