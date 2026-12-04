import { Icon, type IconName } from './icons';
import { navigate } from './navigation';
import { Tooltip } from './overlays';

export type View = 'overview' | 'mailboxes' | 'forwarding' | 'deleted' | 'incoming' | 'backups' | 'outgoing' | 'server' | 'settings' | 'domains' | 'setup';
interface Item { view: View; label: string; path: string; icon: IconName }

// One list drives the desktop rail and the mobile drawer.
export const NAVIGATION_ITEMS: Item[] = [
  { view: 'overview', label: 'Overview', path: '/', icon: 'GridViewOutlined' },
  { view: 'domains', label: 'Domains', path: '/domains', icon: 'LanguageRounded' },
  { view: 'mailboxes', label: 'Mailboxes', path: '/mailboxes', icon: 'MailOutlineOutlined' },
  { view: 'forwarding', label: 'Forwarding', path: '/forwarding', icon: 'ForwardToInboxOutlined' },
  { view: 'incoming', label: 'Incoming', path: '/incoming', icon: 'MoveToInboxOutlined' },
  { view: 'outgoing', label: 'Outgoing', path: '/outgoing', icon: 'OutboxOutlined' },
  { view: 'deleted', label: 'Deleted', path: '/deleted', icon: 'DeleteOutlined' },
  { view: 'backups', label: 'Backups', path: '/backups', icon: 'BackupOutlined' },
  { view: 'server', label: 'Server', path: '/server', icon: 'DnsOutlined' },
  { view: 'settings', label: 'Settings', path: '/settings', icon: 'SettingsOutlined' },
];

// Icon and label side by side; `compact` shows the icons only (the label stays for screen
// readers and appears as a tooltip).
// Shown first while setup is not finished (R9 10.2).
const SETUP_ITEM: Item = { view: 'setup', label: 'Setup', path: '/setup', icon: 'AddCircleOutlineRounded' };

export function NavigationList({ current, onNavigate, compact = false, setupPending = false }: { current: View; onNavigate?: () => void; compact?: boolean; setupPending?: boolean }) {
  const items = setupPending ? [SETUP_ITEM, ...NAVIGATION_ITEMS] : NAVIGATION_ITEMS;
  return <nav aria-label="Main" className="nav-list">
    {items.map(item => {
      const button = <button key={item.view} type="button" className="nav-item" aria-current={item.view === current ? 'page' : undefined}
        onClick={() => { navigate(item.path); onNavigate?.(); }}><Icon name={item.icon} size={22}/><span className={compact ? 'visually-hidden' : undefined}>{item.label}</span></button>;
      return compact ? <Tooltip key={item.view} title={item.label} placement="right">{button}</Tooltip> : button;
    })}
  </nav>;
}
