import { useEffect, useState } from 'react';
import { change, get, type Listed, type Mailbox, type Message } from './api';
import type { Draft } from './Compose';
import { addressList, fileSize, folderName, personName, quoted } from './people';
import { formatDate, formatTime } from '../format';
import { Icon } from '../icons';
import { Alert, Button, Chip, IconButton, Skeleton } from '../kit';
import { MenuButton, Tooltip, type MenuEntry } from '../overlays';

interface ReaderProps {
  id: number; mailbox: Mailbox; inDrafts: boolean; version: number;
  onClose: () => void; onWrite: (draft: Draft) => void; onChanged: () => void;
  notify: (text: string, tone?: 'success' | 'error') => void;
}

export function Reader({ id, mailbox, inDrafts, version, onClose, onWrite, onChanged, notify }: ReaderProps) {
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
  const star: MenuEntry = { label: message.starred ? 'Remove Star' : 'Star', icon: message.starred ? 'StarRounded' : 'StarBorderRounded',
    onSelect: () => { void act(path, { starred: !message.starred }, 'PATCH'); } };
  const unread: MenuEntry = { label: 'Mark Unread', icon: 'MarkEmailUnreadOutlined', onSelect: () => { void leave(path, { seen: false }, 'PATCH', 'Marked Unread'); } };
  const labelItems: MenuEntry[] = labels.map(label => {
    const on = message.labels.includes(label.id);
    return { label: label.name, icon: on ? 'CheckRounded' : 'LabelOutlined', onSelect: () => { void act(`${path}/labels/${label.id}`, {}, on ? 'DELETE' : 'PUT'); } };
  });
  const moveItems: MenuEntry[] = mailbox.folders.map(folder => ({
    label: folderName(folder), onSelect: () => { void leave(`${path}/move`, { folder: folder.id }, 'POST', `Moved to ${folderName(folder)}`); },
  }));
  return <article className="wm-message">
    <div className="wm-toolbar row nowrap">
      <Back onClose={onClose}/>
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
        {labelItems.length > 0 && <MenuButton label="Labels" icon="LabelOutlined" items={labelItems}/>}
        <MenuButton label="Move To" icon="DriveFileMoveOutlined" items={moveItems}/>
      </span>
      <span className="wm-more"><MenuButton label="More Actions" items={[star, unread,
        ...labelItems.map(item => ({ ...item, label: `Label ${item.label}` })),
        ...moveItems.map(item => ({ ...item, label: `Move to ${item.label}` }))]}/></span>
      <IconButton danger label="Delete" icon="DeleteOutlined" onClick={() => { void leave(path, {}, 'DELETE', 'Deleted'); }}/>
    </div>
    <h2 className="wm-message-subject keep-case">{message.subject || '(No Subject)'}</h2>
    {message.labels.length > 0 && <div className="row">{message.labels.map(labelId => {
      const label = labels.find(entry => entry.id === labelId);
      return label && <Chip key={labelId} icon="LabelOutlined" label={label.name} className="keep-case"/>;
    })}</div>}
    <Headers message={message}/>
    {thread.length > 1 && <Conversation thread={thread} current={id}/>}
    {message.has_html
      ? <div className="wm-html stack">
        {!images && <div className="row"><Button small icon="ImageOutlined" onClick={() => setImages(true)}>Show Images</Button></div>}
        <iframe className="wm-frame" title="Message" sandbox="allow-popups allow-popups-to-escape-sandbox" referrerPolicy="no-referrer"
          src={`/api/webmail${path}/html${images ? '?images=true' : ''}`}/>
      </div>
      : <pre className="wm-text keep-case">{message.text}</pre>}
    {message.attachments.length > 0 && <ul className="wm-files">
      {message.attachments.map(file => <li key={file.index}>
        <a className="btn small keep-case" href={`/api/webmail${path}/attachments/${file.index}`} download={file.name}>
          <Icon name="FileDownloadOutlined" size={18}/>{file.name}<span className="muted number">{fileSize(file.size)}</span>
        </a>
      </li>)}
    </ul>}
  </article>;
}

function Back({ onClose }: { onClose: () => void }) {
  return <IconButton className="wm-back" label="Back" icon="ArrowBackRounded" onClick={onClose}/>;
}

function Headers({ message }: { message: Message }) {
  const sender = message.from[0];
  return <div className="wm-headers">
    <div className="row spread">
      <Tooltip title={sender?.address ?? ''}><strong className="keep-case">{sender ? personName(sender) : 'Unknown'}</strong></Tooltip>
      {message.date !== null && <span className="small muted number">{formatDate(message.date)}, {formatTime(message.date)}</span>}
    </div>
    {[['To', message.to], ['Cc', message.cc], ['Bcc', message.bcc]].map(([label, people]) => (people as Message['to']).length > 0 &&
      <div key={label as string} className="small muted keep-case"><span className="wm-header-name">{label as string}</span>{addressList(people as Message['to'])}</div>)}
  </div>;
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
