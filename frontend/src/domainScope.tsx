// The domain picked in the top bar (D-227): Mailboxes, Forwarding, Incoming and Outgoing show only
// that domain's mailboxes. Kept in memory only (the browser stores nothing but the theme).
import { createContext, useContext, useEffect, useState, type ReactNode } from 'react';
import { api } from './api';
import { domainChoices, type DomainChoice, type DomainList } from './domains';
import { Icon } from './icons';

export const ALL_DOMAINS = '';

interface DomainScope { domain: string; choices: DomainChoice[]; choose: (domain: string) => void }

const Context = createContext<DomainScope>({ domain: ALL_DOMAINS, choices: [], choose: () => {} });

// `refreshKey` reloads the domain list (the page path), so a domain added in Settings appears.
export function DomainScopeProvider({ active, refreshKey, children }: { active: boolean; refreshKey: string; children: ReactNode }) {
  const [list, setList] = useState<DomainList | null>(null);
  const [picked, setPicked] = useState(ALL_DOMAINS);
  useEffect(() => {
    if (!active) { setList(null); setPicked(ALL_DOMAINS); return; }
    void api<DomainList>('/domains').then(setList).catch(() => {});
  }, [active, refreshKey]);
  const choices = list ? domainChoices(list) : [];
  // A picked domain that has since been deleted falls back to all domains.
  const domain = choices.some(choice => choice.name === picked) ? picked : ALL_DOMAINS;
  return <Context.Provider value={{ domain, choices, choose: setPicked }}>{children}</Context.Provider>;
}

export function useDomainScope(): DomainScope { return useContext(Context); }

export function inDomain(address: string, domain: string): boolean {
  return domain === ALL_DOMAINS || address.endsWith(`@${domain}`);
}

// Hidden while there is only one domain: there is nothing to switch.
export function DomainSwitcher() {
  const { domain, choices, choose } = useDomainScope();
  if (choices.length < 2) return null;
  return <label className="domain-switch">
    <span className="visually-hidden">Domain</span>
    <select value={domain} onChange={event => choose(event.target.value)}>
      <option value={ALL_DOMAINS}>All domains</option>
      {choices.map(choice => <option key={choice.name} value={choice.name}>{choice.label}</option>)}
    </select>
    <Icon name="ArrowDropDownRounded" className="select-arrow"/>
  </label>;
}
