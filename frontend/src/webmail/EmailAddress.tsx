import { Fragment, type MouseEvent, type ReactNode } from 'react';
import type { Person } from './api';
import type { Draft } from './Compose';
import { Tooltip } from '../overlays';

export interface AddressActions {
  onWrite: (draft: Draft) => void;
  notify: (text: string, tone?: 'success' | 'error') => void;
}

/** An email address anywhere in the webmail: left click writes to it, right click copies it. */
export function EmailAddress({ person, actions, children }: { person: Person; actions: AddressActions; children?: ReactNode }) {
  const address = person.address ?? '';
  if (!address) return <span className="keep-case">{person.name ?? ''}</span>;
  async function copy(event: MouseEvent) {
    event.preventDefault();
    try { await navigator.clipboard.writeText(address); actions.notify(`Copied ${address}`); }
    catch { actions.notify('Copy failed', 'error'); }
  }
  return <Tooltip title={`${address} · Click to write · Right-click to copy`}>
    <button type="button" className="wm-email keep-case" onClick={() => actions.onWrite({ to: address })} onContextMenu={event => { void copy(event); }}>
      {children ?? address}
    </button>
  </Tooltip>;
}

/** People as "Name <address>" each, comma-separated; the user is "me". */
export function PeopleList({ people, self, actions }: { people: Person[]; self: string; actions: AddressActions }) {
  return <>{people.map((person, index) => <Fragment key={`${person.address}-${index}`}>
    {index > 0 && ', '}
    <EmailAddress person={person} actions={actions}>
      {person.address?.toLowerCase() === self.toLowerCase() ? 'me' : person.name?.trim()
        ? <><span className="wm-person-name">{person.name}</span> <span className="muted">&lt;{person.address}&gt;</span></>
        : person.address}
    </EmailAddress>
  </Fragment>)}</>;
}

const PATTERN = /([A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,})|(https?:\/\/[^\s<>"')\]]+)/g;

/** Plain text with its addresses and web links made usable. */
export function LinkedText({ text, actions }: { text: string; actions: AddressActions }) {
  const parts: ReactNode[] = [];
  let last = 0;
  for (const match of text.matchAll(PATTERN)) {
    const start = match.index ?? 0;
    if (start > last) parts.push(text.slice(last, start));
    const [found, email, link] = match;
    parts.push(email
      ? <EmailAddress key={start} person={{ name: null, address: email }} actions={actions}/>
      : <a key={start} href={link} target="_blank" rel="noopener noreferrer">{found}</a>);
    last = start + found.length;
  }
  parts.push(text.slice(last));
  return <>{parts}</>;
}
