import { useCallback, useEffect, useState } from 'react';
import { api, cached, type Authorize, type Notify } from './api';
import type { DomainList, MailDomain } from './domains';

const REFRESH_MILLISECONDS = 15000;

// The domain list (stored results, no DNS on read), refreshed every 15 s while shown.
export function useDomains(authorize: Authorize, notify: Notify) {
  const [list, setList] = useState<DomainList | null>(() => cached<DomainList>('/domains') ?? null);
  const [checking, setChecking] = useState<string[]>([]);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const load = useCallback(async () => {
    try { setList(await api<DomainList>('/domains')); setError(''); }
    // A read cut off by a sign-in step is not a failure; the next refresh follows.
    catch (failure) { if ((failure as Error).name !== 'AbortError') setError((failure as Error).message); }
  }, []);
  useEffect(() => { void load(); const timer = window.setInterval(() => { void load(); }, REFRESH_MILLISECONDS); return () => window.clearInterval(timer); }, [load]);
  async function check(name: string) {
    setChecking(names => [...names, name]); setError('');
    try {
      const checked = await api<MailDomain>(`/domains/${encodeURIComponent(name)}/check`, {});
      setList(current => current && { ...current, domains: current.domains.map(domain => domain.name === name ? checked : domain) });
    } catch (failure) { setError((failure as Error).message); }
    finally { setChecking(names => names.filter(item => item !== name)); }
  }
  // One change at a time, so a double click cannot send it twice.
  function change(operation: () => Promise<unknown>, done: () => void, message: string) {
    authorize(async () => {
      setBusy(true);
      try { await operation(); done(); notify(message); await load(); }
      finally { setBusy(false); }
    });
  }
  const add = (name: string, onAdded: () => void) => change(() => api<MailDomain>('/domains', { name }), onAdded, 'Domain added');
  const remove = (name: string, onRemoved: () => void) =>
    change(() => api(`/domains/${encodeURIComponent(name)}`, {}, 'DELETE'), onRemoved, 'Domain removed');
  const retrySetup = (name: string) =>
    change(() => api(`/domains/${encodeURIComponent(name)}/setup`, {}), () => {}, 'Setup run again');
  return { list, checking, busy, error, load, check, add, remove, retrySetup };
}
