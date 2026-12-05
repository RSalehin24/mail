import { Fragment, useEffect, useState } from 'react';
import { change, get, type Listed, type Mailbox, type Message, type Person } from './api';
import { LinkedText, PeopleList, type AddressActions } from './EmailAddress';
import { LabelTag } from './Sidebar';
import { LabelPicker } from './LabelPicker';
import type { Draft } from './Compose';
import { addressList, fileSize, folderName, labelColor, labelTags, personName, quoted } from './people';
import { formatDate, formatDayWithDate, formatTime } from '../format';
import { Icon } from '../icons';
import { Alert, Button, IconButton, Skeleton } from '../kit';
import { MenuButton, Tooltip, type MenuEntry } from '../overlays';

interface ReaderProps {
  id: number; mailbox: Mailbox; inDrafts: boolean; version: number; self: string;
  listHidden: boolean; onToggleList: () => void; stepping: Stepping;
  onClose: () => void; onWrite: (draft: Draft) => void; onChanged: () => void;
  notify: (text: string, tone?: 'success' | 'error') => void;
}

/** Moving to the newer or older email of the list (buttons here, arrow keys in Mail). */
export interface Stepping { newer: boolean; older: boolean; position: string; step: (direction: 1 | -1) => void }

export function Reader({ id, mailbox, inDrafts, version, self, listHidden, onToggleList, stepping, onClose, onWrite, onChanged, notify }: ReaderProps) {
  const [message, setMessage] = useState<Message | null>(null);
  const [thread, setThread] = useState<Listed[]>([]);
  const [error, setError] = useState('');
  const [images, setImages] = useState(false);
  useEffect(() => {
    let current = true;
    get<Message>(`/messages/${id}`).then(result => { if (current) setMessage(result); })
      .catch(failure => { if (current) setError((failure as Error).message); });
    get<{ items: Listed[] }>(`/messages/${id}/conversation`).then(result => { if (current) setThread(result.items); })
      .catch(() => { if (current) setThread([]); });
    return () => { current = false; };
  }, [id, version]);
  if (error) return <div className="wm-pad stack"><Back onClose={onClose}/><Alert tone="error">{error}</Alert></div>;
  if (!message) return <div className="wm-pad stack"><Skeleton/><Skeleton short/></div>;

  async function act(path: string, body: unknown, method: string, done?: string) {
    try { await change(path, body, method); onChanged(); if (done) notify(done); }
    catch (failure) { notify((failure as Error).message, 'error'); }
  }
  const leave = async (path: string, body: unknown, method: string, done: string) => { await act(path, body, method, done); onClose(); };
  const path = `/messages/${id}`;
  const labels = mailbox.labels;
  const tags = labelTags(labels);
  // Images shown inside the message are not listed again as files to download.
  const files = message.attachments.filter(file => !file.inline);
  const star: MenuEntry = { label: message.starred ? 'Remove Star' : 'Star', icon: message.starred ? 'StarRounded' : 'StarBorderRounded',
    onSelect: () => { void act(path, { starred: !message.starred }, 'PATCH'); } };
  const unread: MenuEntry = { label: 'Mark Unread', icon: 'MarkEmailUnreadOutlined', onSelect: () => { void leave(path, { seen: false }, 'PATCH', 'Marked Unread'); } };
  const moveItems: MenuEntry[] = mailbox.folders.map(folder => ({
    label: folderName(folder), onSelect: () => { void leave(`${path}/move`, { folder: folder.id }, 'POST', `Moved to ${folderName(folder)}`); },
  }));
  return <article className="wm-message">
    <div className="wm-toolbar row nowrap">
      <Back onClose={onClose}/>
      <IconButton className="wm-list-toggle" label={listHidden ? 'Show Message List' : 'Hide Message List'}
        icon={listHidden ? 'CloseFullscreenRounded' : 'OpenInFullRounded'} aria-pressed={listHidden} onClick={onToggleList}/>
      {inDrafts
        ? <Button small icon="EditOutlined" onClick={() => onWrite(editDraft(message))}>Edit Draft</Button>
        : <>
          <IconButton label="Reply" icon="ReplyRounded" onClick={() => onWrite(reply(message, false))}/>
          <IconButton label="Reply All" icon="ReplyAllRounded" onClick={() => onWrite(reply(message, true))}/>
          <IconButton label="Forward" icon="ForwardRounded" onClick={() => onWrite(forward(message))}/>
        </>}
      <span className="grow"/>
      <span className="wm-wide row nowrap">
        <IconButton label={star.label} icon={message.starred ? 'StarRounded' : 'StarBorderRounded'} className={message.starred ? 'wm-star on' : 'wm-star'} onClick={star.onSelect}/>
        <IconButton label="Mark Unread" icon="MarkEmailUnreadOutlined" onClick={unread.onSelect}/>
        <LabelPicker message={message} labels={labels} trigger="icon" onChanged={onChanged} notify={notify}/>
        <MenuButton label="Move To" icon="DriveFileMoveOutlined" items={moveItems}/>
      </span>
      <span className="wm-more"><MenuButton label="More Actions" items={[star, unread,
        ...moveItems.map(item => ({ ...item, label: `Move to ${item.label}` }))]}/></span>
      <IconButton danger label="Delete" icon="DeleteOutlined" onClick={() => { void leave(path, {}, 'DELETE', 'Deleted'); }}/>
      <span className="wm-steps row nowrap">
        {stepping.position && <span className="small muted number">{stepping.position}</span>}
        <IconButton label="Newer (←)" icon="ChevronLeftRounded" disabled={!stepping.newer} onClick={() => stepping.step(-1)}/>
        <IconButton label="Older (→)" icon="ChevronRightRounded" disabled={!stepping.older} onClick={() => stepping.step(1)}/>
      </span>
    </div>
    <div className="wm-subject-row">
      <h2 className="wm-message-subject keep-case">{message.subject || '(No Subject)'}</h2>
      {message.labels.map(labelId => {
        const label = labels.find(entry => entry.id === labelId);
        return label && <span key={labelId} className="wm-label-chip keep-case"><LabelTag tag={tags.get(labelId) ?? ''} color={labelColor(labelId)}/>{label.name}</span>;
      })}
      <LabelPicker message={message} labels={labels} trigger="chip" onChanged={onChanged} notify={notify}/>
    </div>
    <Headers message={message} self={self} actions={{ onWrite, notify }}/>
    {thread.length > 1 && <Conversation thread={thread} current={id}/>}
    {message.has_html
      ? <div className="wm-html stack">
        {!images && <div className="row"><Button small icon="ImageOutlined" onClick={() => setImages(true)}>Show Images</Button></div>}
        <iframe className="wm-frame" title="Message" sandbox="allow-popups allow-popups-to-escape-sandbox" referrerPolicy="no-referrer"
          src={`/api/webmail${path}/html${images ? '?images=true' : ''}`}/>
      </div>
      : <div className="wm-text keep-case"><LinkedText text={message.text} actions={{ onWrite, notify }}/></div>}
    {files.length > 0 && <ul className="wm-files" aria-label="Attachments">
      {files.map(file => <li key={file.index}>
        <a className="wm-file-card keep-case" href={`/api/webmail${path}/attachments/${file.index}`} download={file.name}>
          <span className="wm-file-icon"><Icon name={file.type.startsWith('image/') ? 'ImageOutlined' : 'AttachFileRounded'}/></span>
          <span className="wm-file-text"><span className="wm-file-name">{file.name}</span><span className="small muted number">{fileSize(file.size)}</span></span>
          <Icon name="FileDownloadOutlined" size={20}/>
        </a>
      </li>)}
    </ul>}
  </article>;
}

function Back({ onClose }: { onClose: () => void }) {
  return <IconButton className="wm-back" label="Back" icon="ArrowBackRounded" onClick={onClose}/>;
}

/** Gmail-like: who wrote it (name and address), when, and to whom; empty Cc and Bcc stay
 * hidden until Details, which shows every field, empty or not. */
function Headers({ message, self, actions }: { message: Message; self: string; actions: AddressActions }) {
  const [details, setDetails] = useState(false);
  const sender = message.from[0];
  const when = message.date ?? message.received;
  const rows: [string, Person[]][] = [['To', message.to], ['Cc', message.cc], ['Bcc', message.bcc]];
  return <div className="wm-headers">
    <Avatar person={sender}/>
    <div className="wm-header-main">
      <div className="wm-header-top">
        <span className="wm-sender">
          {sender ? <PeopleList people={[sender]} self="" actions={actions}/> : <span className="muted">Unknown</span>}
        </span>
        <Tooltip title={`${formatDate(when)}, ${formatTime(when)}`}><span className="small muted number wm-when">{formatDate(when)}, {formatTime(when)}</span></Tooltip>
      </div>
      {!details && rows.filter(([, people]) => people.length > 0).map(([label, people]) =>
        <div key={label} className="wm-header-line small"><span className="wm-header-name">{label}</span><span><PeopleList people={people} self={self} actions={actions}/></span></div>)}
      <button type="button" className="wm-details-toggle small" aria-expanded={details} onClick={() => setDetails(!details)}>
        {details ? 'Hide Details' : 'Details'}<Icon name={details ? 'ExpandLessRounded' : 'ExpandMoreRounded'} size={18}/>
      </button>
      {details && <dl className="wm-details small">
        {([['From', message.from], ['Reply-To', message.reply_to], ...rows] as [string, Person[]][]).map(([label, people]) => <Fragment key={label}>
          <dt>{label}</dt><dd><PeopleList people={people} self={self} actions={actions}/></dd>
        </Fragment>)}
        <dt>Date</dt><dd className="number">{formatDayWithDate(when)}, {formatTime(when)}</dd>
        <dt>Subject</dt><dd className="keep-case">{message.subject}</dd>
      </dl>}
    </div>
  </div>;
}

const AVATAR_COLORS = ['#15803d', '#2563eb', '#c026d3', '#c2410c', '#0e7490', '#7c3aed', '#be185d', '#a16207'];

function Avatar({ person }: { person: Person | undefined }) {
  const key = (person?.address ?? '').toLowerCase();
  const hash = [...key].reduce((sum, character) => (sum * 31 + character.charCodeAt(0)) >>> 0, 7);
  const initial = (person?.name?.trim() || person?.address || '?').charAt(0).toUpperCase();
  return <span className="wm-avatar" aria-hidden style={{ background: AVATAR_COLORS[hash % AVATAR_COLORS.length] }}>{initial}</span>;
}

function Conversation({ thread, current }: { thread: Listed[]; current: number }) {
  return <ol className="wm-thread" aria-label="Conversation">
    {thread.map(item => <li key={item.id} className={item.id === current ? 'current' : ''}>
      <a href={`${window.location.pathname}?m=${item.id}`} className="keep-case" aria-current={item.id === current ? 'true' : undefined}
        onClick={event => { event.preventDefault(); window.history.pushState(null, '', `${window.location.pathname}?m=${item.id}`); window.dispatchEvent(new PopStateEvent('popstate')); }}>
        <span>{personName(item.from)}</span><span className="muted small number">{formatDate(item.date)}</span>
      </a>
    </li>)}
  </ol>;
}

const prefixed = (prefix: string, subject: string) => (subject.toLowerCase().startsWith(prefix.toLowerCase()) ? subject : `${prefix} ${subject}`);

function attribution(message: Message): string {
  const sender = message.from[0];
  const when = message.date === null ? '' : `On ${formatDate(message.date)}, ${formatTime(message.date)}, `;
  return `${when}${sender ? personName(sender) : 'Unknown'} wrote:`;
}

const addresses = (people: Message['to']) => people.map(person => person.address ?? '').filter(Boolean);

/** To the sender (or their Reply-To); reply all adds everyone else. The user is left out in
 * Compose, which knows their address; replying to one's own sent mail goes to its recipients. */
function reply(message: Message, all: boolean): Draft {
  const to = addresses(message.reply_to.length ? message.reply_to : message.from);
  const others = all ? [...addresses(message.to), ...addresses(message.cc)] : [];
  return {
    to: to.join(', '), cc: others.join(', '), subject: prefixed('Re:', message.subject),
    quote: `${attribution(message)}\n${quoted(message.text)}`, in_reply_to: message.id,
    excludeSelf: true, fallbackTo: addresses(message.to).join(', '),
  };
}

function forward(message: Message): Draft {
  const sender = message.from[0];
  const header = ['---------- Forwarded message ----------',
    `From: ${sender ? `${personName(sender)} <${sender.address ?? ''}>` : ''}`,
    message.date === null ? '' : `Date: ${formatDate(message.date)}, ${formatTime(message.date)}`,
    `Subject: ${message.subject}`, `To: ${addressList(message.to)}`].filter(Boolean).join('\n');
  return { subject: prefixed('Fwd:', message.subject), quote: `${header}\n\n${message.text}`, forward: message.id, forwardFiles: message.attachments };
}

function editDraft(message: Message): Draft {
  return {
    to: addressList(message.to), cc: addressList(message.cc), bcc: addressList(message.bcc), subject: message.subject,
    text: message.text.replace(/\r?\n$/, ''), draft: message.id, draftFiles: message.attachments,
  };
}
