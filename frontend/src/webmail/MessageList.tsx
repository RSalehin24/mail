import { change, type Listed, type Page } from './api';
import { personName } from './people';
import { formatDate, formatTime } from '../format';
import { Icon } from '../icons';
import { IconButton, Skeleton } from '../kit';
import { Tooltip } from '../overlays';

interface ListProps {
  page: Page | null; offset: number; size: number; selected: number | null;
  onOffset: (offset: number) => void; onOpen: (id: number, seen: boolean) => void;
  onChanged: () => void; notify: (text: string, tone?: 'success' | 'error') => void;
}

export function MessageList({ page, offset, size, selected, onOffset, onOpen, onChanged, notify }: ListProps) {
  if (!page) return <div className="stack wm-pad">{[0, 1, 2, 3].map(key => <Skeleton key={key}/>)}</div>;
  if (!page.items.length) return <div className="wm-empty" aria-label="No Messages"><Icon name="InboxOutlined" size={48}/></div>;
  async function star(item: Listed) {
    try { await change(`/messages/${item.id}`, { starred: !item.starred }, 'PATCH'); onChanged(); }
    catch (failure) { notify((failure as Error).message, 'error'); }
  }
  const last = Math.min(offset + size, page.total);
  return <>
    <ul className="wm-rows">
      {page.items.map(item => <li key={item.id} className={['wm-row', item.seen ? '' : 'unread', item.id === selected ? 'selected' : ''].filter(Boolean).join(' ')}>
        <IconButton small label={item.starred ? 'Starred' : 'Not Starred'} icon={item.starred ? 'StarRounded' : 'StarBorderRounded'}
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

/** Today's mail by its time, older mail by its date. */
function rowDate(date: number): string {
  const day = formatDate(date);
  return day === 'Today' ? formatTime(date) : day;
}
