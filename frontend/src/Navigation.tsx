import { Icon, type IconName } from './icons';
import { navigate } from './navigation';

export type View = 'overview' | 'mailboxes' | 'forwarding' | 'deleted' | 'incoming' | 'backups' | 'outgoing' | 'server' | 'settings' | 'domains';
interface Item { view: View; label: string; path: string; icon: IconName }

// One list drives the desktop rail and the mobile drawer.
export const NAVIGATION_ITEMS: Item[] = [
  { view: 'overview', label: 'Overview', path: '/', icon: 'GridViewOutlined' },
  { view: 'mailboxes', label: 'Mailboxes', path: '/mailboxes', icon: 'MailOutlineOutlined' },
  { view: 'domains', label: 'Domains', path: '/domains', icon: 'LanguageRounded' },
  { view: 'forwarding', label: 'Forwarding', path: '/forwarding', icon: 'ForwardToInboxOutlined' },
  { view: 'incoming', label: 'Incoming', path: '/incoming', icon: 'MoveToInboxOutlined' },
  { view: 'outgoing', label: 'Outgoing', path: '/outgoing', icon: 'OutboxOutlined' },
  { view: 'deleted', label: 'Deleted', path: '/deleted', icon: 'DeleteOutlined' },
  { view: 'backups', label: 'Backups', path: '/backups', icon: 'BackupOutlined' },
  { view: 'server', label: 'Server', path: '/server', icon: 'DnsOutlined' },
  { view: 'settings', label: 'Settings', path: '/settings', icon: 'SettingsOutlined' },
];

export function NavigationList({ current, onNavigate }: { current: View; onNavigate?: () => void }) {
  return <nav aria-label="Main" className="nav-list">
    {NAVIGATION_ITEMS.map(item => <button key={item.view} type="button" className="nav-item" aria-current={item.view === current ? 'page' : undefined}
      onClick={() => { navigate(item.path); onNavigate?.(); }}><Icon name={item.icon} size={22}/><span>{item.label}</span></button>)}
  </nav>;
}
