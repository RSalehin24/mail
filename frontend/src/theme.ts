import { useEffect, useState } from 'react';

// Colour mode: System, Light or Dark. The choice is the only thing the UI keeps in the browser
// (localStorage key `theme`); the page reads it before React starts, so nothing flashes.
export type Mode = 'system' | 'light' | 'dark';
export const MODE_KEY = 'theme';
const DARK_QUERY = '(prefers-color-scheme: dark)';

// Storage can be blocked (privacy settings); the UI then follows the system and forgets the choice.
export function storedMode(): Mode {
  try {
    const value = localStorage.getItem(MODE_KEY);
    return value === 'light' || value === 'dark' ? value : 'system';
  } catch { return 'system'; }
}

function remember(mode: Mode) {
  try { if (mode === 'system') localStorage.removeItem(MODE_KEY); else localStorage.setItem(MODE_KEY, mode); }
  catch { /* blocked storage: the choice lasts until the page is reloaded */ }
}

function apply(mode: Mode) {
  const dark = mode === 'dark' || (mode === 'system' && window.matchMedia(DARK_QUERY).matches);
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
}

// Whether the desktop navigation shows icons only. Like the theme it is a display choice kept in
// the browser (localStorage key `navigation`); nothing else is stored there.
export const RAIL_KEY = 'navigation';

export function useCompactRail(): [boolean, (compact: boolean) => void] {
  const [compact, setCompact] = useState(() => { try { return localStorage.getItem(RAIL_KEY) === 'icons'; } catch { return false; } });
  function choose(next: boolean) {
    try { if (next) localStorage.setItem(RAIL_KEY, 'icons'); else localStorage.removeItem(RAIL_KEY); }
    catch { /* blocked storage: the choice lasts until the page is reloaded */ }
    setCompact(next);
  }
  return [compact, choose];
}

export function useMode(): [Mode, (mode: Mode) => void] {
  const [mode, setMode] = useState<Mode>(storedMode);
  useEffect(() => {
    apply(mode);
    if (mode !== 'system') return;
    const query = window.matchMedia(DARK_QUERY);
    const follow = () => apply('system');
    query.addEventListener('change', follow);
    return () => query.removeEventListener('change', follow);
  }, [mode]);
  function choose(next: Mode) {
    remember(next);
    setMode(next);
  }
  return [mode, choose];
}

export function applyStoredMode() { apply(storedMode()); }
