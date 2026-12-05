// The webmail's address bar: `/` (Inbox), `/unread`, `/folder/7`, `/label/3` or `/search/<words>`, and the
// open message as `?m=42`. Back and forward move between them.
import { useEffect, useState } from 'react';
import type { Source } from './api';

export interface Place { source: Source | null; message: number | null }

export function readPlace(location: Location = window.location): Place {
  const parts = location.pathname.split('/').filter(Boolean);
  const number = (text: string | undefined) => (text && /^\d+$/.test(text) ? Number(text) : null);
  const id = number(parts[1]);
  let source: Source | null = null;
  if (parts[0] === 'folder' && id !== null) source = { kind: 'folder', id };
  else if (parts[0] === 'label' && id !== null) source = { kind: 'label', id };
  else if (parts[0] === 'search' && parts[1]) source = { kind: 'search', query: decodeURIComponent(parts[1]) };
  else if (parts[0] === 'unread') source = { kind: 'unread' };
  return { source, message: number(new URLSearchParams(location.search).get('m') ?? undefined) };
}

export function placePath({ source, message }: Place): string {
  let path = '/';
  if (source?.kind === 'folder') path = `/folder/${source.id}`;
  else if (source?.kind === 'label') path = `/label/${source.id}`;
  else if (source?.kind === 'search') path = `/search/${encodeURIComponent(source.query)}`;
  else if (source?.kind === 'unread') path = '/unread';
  return message === null ? path : `${path}?m=${message}`;
}

export function go(place: Place) {
  const path = placePath(place);
  if (`${window.location.pathname}${window.location.search}` !== path) window.history.pushState(null, '', path);
  window.dispatchEvent(new PopStateEvent('popstate'));
}

export function usePlace(): Place {
  const [place, setPlace] = useState(readPlace);
  useEffect(() => {
    const update = () => setPlace(readPlace());
    window.addEventListener('popstate', update);
    return () => window.removeEventListener('popstate', update);
  }, []);
  return place;
}

export function sameSource(left: Source | null, right: Source | null): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}
