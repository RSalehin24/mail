import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { change, get, listPath, type Mailbox, type Page, type Source } from './api';
import { go, placePath, readPlace, sameSource, usePlace } from './route';
import { Sidebar } from './Sidebar';
import { MessageList } from './MessageList';
import { Reader, type Stepping } from './Reader';
import { Compose, type Draft } from './Compose';
import { SettingsDialog } from './SettingsDialog';
import { IconButton } from '../kit';
import { Drawer, Toast } from '../overlays';
import { useCompactRail } from '../theme';
import { Icon } from '../icons';

const PAGE_SIZE = 50;
/** Changes often come in bursts (a move touches two folders): one refresh for a burst. */
const SETTLE_MILLISECONDS = 300;

type Note = { text: string; tone: 'success' | 'error' } | null;

// Folders and labels, the list of the chosen one, and the open message; kept fresh by the
// server's live updates while the page is open.
export function Mail({ address, onSignedOut }: { address: string; onSignedOut: () => void }) {
  const place = usePlace();
  const [mailbox, setMailbox] = useState<Mailbox | null>(null);
  const [page, setPage] = useState<Page | null>(null);
  const [offset, setOffset] = useState(0);
  const [checked, setChecked] = useState<number[]>([]);
  const [version, setVersion] = useState(0);
  const [compose, setCompose] = useState<Draft | null>(null);
  const [settings, setSettings] = useState(false);
  const [drawer, setDrawer] = useState(false);
  const [note, setNote] = useState<Note>(null);
  const refresh = useCallback(() => setVersion(value => value + 1), []);
  const notify = useCallback((text: string, tone: 'success' | 'error' = 'success') => setNote({ text, tone }), []);
  const inboxId = mailbox?.folders.find(folder => folder.name === 'INBOX')?.id;
  // Keyed by its path: opening a message makes a new `place` but must not change the list.
  const sourceKey = placePath({ source: place.source, message: null });
  const source = useMemo<Source | null>(
    () => readPlace({ pathname: sourceKey, search: '' } as Location).source
      ?? (inboxId === undefined ? null : { kind: 'folder', id: inboxId }),
    [sourceKey, inboxId]);

  useEffect(() => {
    get<Mailbox>('/mailbox').then(setMailbox).catch(failure => notify((failure as Error).message, 'error'));
  }, [version, notify]);
  useEffect(() => { setOffset(0); }, [source]);
  useEffect(() => { setChecked([]); }, [source, offset]);
  // Messages that left the list (moved, deleted) leave the selection too.
  useEffect(() => { if (page) setChecked(current => current.filter(id => page.items.some(item => item.id === id))); }, [page]);
  useEffect(() => {
    if (!source) return;
    let current = true;
    get<Page>(listPath(source, offset, PAGE_SIZE))
      .then(result => { if (current) setPage(result); })
      .catch(failure => { if (current) notify((failure as Error).message, 'error'); });
    return () => { current = false; };
  }, [source, offset, version, notify]);
  useLiveUpdates(refresh);
  const stepping = useStepping({ page, offset, opened: place.message }, { open: (id, seen) => { void open(id, seen); }, setOffset });
  useArrowKeys(stepping, place.message !== null ? () => go({ source: place.source, message: null }) : null);

  const pick = useCallback((next: Source) => { setDrawer(false); go({ source: next, message: null }); }, []);
  const open = useCallback(async (id: number, seen: boolean) => {
    go({ source: place.source, message: id });
    if (!seen) { await change(`/messages/${id}`, { seen: true }, 'PATCH').catch(() => undefined); refresh(); }
  }, [place.source, refresh]);
  const drafts = mailbox?.folders.find(folder => folder.special === '\\Drafts');
  const inDrafts = !!drafts && sameSource(source, { kind: 'folder', id: drafts.id });
  const signOut = async () => { await change('/logout').catch(() => undefined); onSignedOut(); };
  const [compact, setCompact] = useCompactRail();
  const [listHidden, setListHidden] = useListHidden();
  const sidebar = (wide: boolean) => mailbox && <Sidebar mailbox={mailbox} source={source} onPick={pick}
    onCompose={() => { setDrawer(false); setCompose({}); }} onChanged={refresh} notify={notify}
    compact={wide && compact} onToggle={wide ? () => setCompact(!compact) : undefined}/>;

  return <div className="wm-shell">
    <aside className={compact ? 'wm-sidebar compact' : 'wm-sidebar'}>{sidebar(true)}</aside>
    {drawer && <Drawer label="Folders" onClose={() => setDrawer(false)}>{sidebar(false)}</Drawer>}
    <div className="wm-main">
      <header className="wm-top">
        <IconButton className="wm-menu" label="Folders" icon="MenuOutlined" onClick={() => setDrawer(true)}/>
        <SearchBox source={source} onSearch={query => pick({ kind: 'search', query })}/>
        <span className="wm-address muted small keep-case">{address}</span>
        <IconButton label="Settings" icon="SettingsOutlined" onClick={() => setSettings(true)}/>
        <IconButton label="Sign Out" icon="LogoutOutlined" onClick={() => { void signOut(); }}/>
      </header>
      <div className={['wm-panes', place.message === null ? '' : 'reading', place.message !== null && listHidden ? 'list-hidden' : ''].filter(Boolean).join(' ')}>
        <section className="wm-list" aria-label="Messages">
          {mailbox && <MessageList page={page} mailbox={mailbox} offset={offset} size={PAGE_SIZE} selected={place.message}
            checked={checked} onCheck={setChecked} onOffset={setOffset}
            onOpen={(id, seen) => { void open(id, seen); }} onChanged={refresh} notify={notify}/>}
        </section>
        <section className="wm-reader" aria-label="Message">
          {place.message !== null && mailbox
            ? <Reader key={place.message} id={place.message} mailbox={mailbox} inDrafts={inDrafts} version={version} self={address}
              listHidden={listHidden} onToggleList={() => setListHidden(!listHidden)} stepping={stepping}
              onClose={() => go({ source: place.source, message: null })} onWrite={setCompose} onChanged={refresh} notify={notify}/>
            : <div className="wm-empty" aria-hidden><Icon name="MailOutlineRounded" size={48}/></div>}
        </section>
      </div>
    </div>
    {compose && <Compose seed={compose} onClose={() => setCompose(null)} onDone={text => { setCompose(null); refresh(); notify(text); }}/>}
    {settings && <SettingsDialog onClose={() => setSettings(false)} notify={notify}/>}
    {note && <Toast text={note.text} tone={note.tone} onClose={() => setNote(null)}/>}
  </div>;
}

function SearchBox({ source, onSearch }: { source: Source | null; onSearch: (query: string) => void }) {
  const [query, setQuery] = useState(source?.kind === 'search' ? source.query : '');
  useEffect(() => { if (source?.kind !== 'search') setQuery(''); }, [source?.kind]);
  return <form role="search" className="wm-search" onSubmit={event => { event.preventDefault(); if (query.trim()) onSearch(query.trim()); }}>
    <Icon name="SearchRounded"/>
    <input type="search" aria-label="Search Mail" placeholder="Search" value={query} maxLength={256} onChange={event => setQuery(event.target.value)}/>
  </form>;
}

/** Newer and older from the open email, in the list's order; past the end of a page the next
 * (or previous) page is loaded and its first (or last) email opened. */
function useStepping(
  { page, offset, opened }: { page: Page | null; offset: number; opened: number | null },
  { open, setOffset }: { open: (id: number, seen: boolean) => void; setOffset: (offset: number) => void },
): Stepping {
  const pending = useRef<'first' | 'last' | null>(null);
  const items = page?.items ?? [];
  useEffect(() => {
    const target = pending.current === 'first' ? items[0] : pending.current === 'last' ? items.at(-1) : undefined;
    if (!target) return;
    pending.current = null;
    open(target.id, target.seen);
  // Only a newly loaded page answers a pending step.
  }, [page]);
  const index = items.findIndex(item => item.id === opened);
  const total = page?.total ?? 0;
  const newer = index > 0 || (index === 0 && offset > 0);
  const older = (index >= 0 && index < items.length - 1) || (index === items.length - 1 && offset + items.length < total);
  const step = (direction: 1 | -1) => {
    if (index < 0) { if (direction === 1 && items[0]) open(items[0].id, items[0].seen); return; }
    const next = items[index + direction];
    if (next) { open(next.id, next.seen); return; }
    if (direction === 1 && older) { pending.current = 'first'; setOffset(offset + PAGE_SIZE); }
    if (direction === -1 && newer) { pending.current = 'last'; setOffset(Math.max(0, offset - PAGE_SIZE)); }
  };
  return { newer, older, position: index >= 0 ? `${offset + index + 1} of ${total}` : '', step };
}

/** ← and K: newer; → and J: older (with nothing open, the first email); Esc closes it. Not
 * while typing, with a dialog open, or with a modifier held. */
function useArrowKeys(stepping: Stepping, close: (() => void) | null) {
  const latest = useRef({ stepping, close });
  latest.current = { stepping, close };
  useEffect(() => {
    const keys = (event: globalThis.KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      const typing = !!target?.closest('input, textarea, select, [contenteditable=true]');
      if (typing || event.altKey || event.ctrlKey || event.metaKey || document.querySelector('[role=dialog], [role=menu]')) return;
      const { stepping: current, close: closing } = latest.current;
      if (event.key === 'ArrowLeft' || event.key === 'k') { event.preventDefault(); if (current.newer) current.step(-1); }
      else if (event.key === 'ArrowRight' || event.key === 'j') { event.preventDefault(); current.step(1); }
      else if (event.key === 'Escape' && closing) closing();
    };
    addEventListener('keydown', keys);
    return () => removeEventListener('keydown', keys);
  }, []);
}

const LIST_KEY = 'message-list';

/** Whether the message list is hidden while a message is open (remembered, like the folders). */
function useListHidden(): [boolean, (hidden: boolean) => void] {
  const [hidden, setHidden] = useState(() => { try { return localStorage.getItem(LIST_KEY) === 'hidden'; } catch { return false; } });
  function choose(next: boolean) {
    try { if (next) localStorage.setItem(LIST_KEY, 'hidden'); else localStorage.removeItem(LIST_KEY); }
    catch { /* blocked storage: the choice lasts until the page is reloaded */ }
    setHidden(next);
  }
  return [hidden, choose];
}

/** Refreshes whenever the server says the user's mail changed (server-sent events). */
function useLiveUpdates(refresh: () => void) {
  useEffect(() => {
    const events = new EventSource('/api/webmail/events');
    let timer = 0;
    events.addEventListener('changed', () => { window.clearTimeout(timer); timer = window.setTimeout(refresh, SETTLE_MILLISECONDS); });
    // A stream refused for good (the session ended) is not retried by the browser: a session
    // check signs the page out if that is why.
    events.addEventListener('error', () => { if (events.readyState === EventSource.CLOSED) get('/session').catch(() => undefined); });
    return () => { window.clearTimeout(timer); events.close(); };
  }, [refresh]);
}
