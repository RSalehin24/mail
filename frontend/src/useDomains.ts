import { useCallback, useEffect, useState } from 'react';
import { api, cached, type Authorize, type Notify } from './api';
import type { DomainList, MailDomain } from './domains';

const REFRESH_MILLISECONDS = 15000;

// The domain list (stored results, no DNS on read), refreshed every 15 s while shown.
export function useDomains(authorize: Authorize, notify: Notify) {
  const [list, setList] = useState<DomainList | null>(() => cached<DomainList>('/domains') ?? null);
  const [checking, setChecking] = useState<string[]>([]);
  const [error, setError] = useState('');
  const load = useCallback(async () => {
    try { setList(await api<DomainList>('/domains')); setError(''); }
    catch (failure) { setError((failure as Error).message); }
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
  function add(name: string, onAdded: () => void) {
    authorize(async () => { await api<MailDomain>('/domains', { name }); onAdded(); notify('Domain added'); await load(); });
  }
  function remove(name: string, onRemoved: () => void) {
    authorize(async () => { await api(`/domains/${encodeURIComponent(name)}`, {}, 'DELETE'); onRemoved(); notify('Domain removed'); await load(); });
  }
  return { list, checking, error, load, check, add, remove };
}
