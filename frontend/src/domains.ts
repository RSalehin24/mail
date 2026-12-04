// Mail domains from `GET /api/domains` (01 section 6.3) and the pure helpers the screens share.

export type CheckState = 'ok' | 'fail' | 'unknown';
export interface DomainCheck { state: CheckState; reason?: string }
export interface DomainRecord { check: string; where: string; type: string; name: string; value: string; priority?: number }
export interface MailDomain {
  name: string; primary: boolean; state: 'pending' | 'active'; created: number; checked_at: number | null;
  mailboxes: number; checks: Record<string, DomainCheck>; records: DomainRecord[];
  // Automatic Cloudflare and Brevo setup (7.15): `manual` when no Cloudflare token was saved.
  setup: 'manual' | 'publishing' | 'authenticating' | 'done' | 'failed'; setup_error: string;
}
// `GET /api/settings/dns`: whether new subdomains can be set up automatically (secrets never sent).
export interface DnsStatus { configured: boolean; zone_id: string | null; brevo_key_saved: boolean; revision: number }
export interface DomainList { primary: string; reserved_labels: string[]; domains: MailDomain[] }
export interface DomainChoice { name: string; pending: boolean; label: string }

const LABEL_PATTERN = /^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/;
const MAX_LABEL_LENGTH = 63;

// Mirrors the server's subdomain rule; the server stays authoritative.
export function validDomainLabel(label: string, reserved: readonly string[], existing: readonly string[]): boolean {
  return label.length <= MAX_LABEL_LENGTH && LABEL_PATTERN.test(label)
    && !reserved.includes(label) && !existing.includes(label);
}

export function fullDomain(label: string, primary: string): string { return `${label}.${primary}`; }

// The first label of each subdomain of the primary, so a duplicate can be refused before sending.
export function existingLabels(list: DomainList): string[] {
  const suffix = `.${list.primary}`;
  return list.domains.filter(domain => domain.name.endsWith(suffix)).map(domain => domain.name.slice(0, -suffix.length));
}

// Primary first, then the others alphabetically; a pending domain says so in its label.
export function domainChoices(list: DomainList): DomainChoice[] {
  const ordered = [...list.domains].sort((left, right) => Number(right.primary) - Number(left.primary) || left.name.localeCompare(right.name));
  return ordered.map(domain => {
    const pending = !domain.primary && domain.state === 'pending';
    return { name: domain.name, pending, label: pending ? `${domain.name} (Pending)` : domain.name };
  });
}

// True when the address is a mailbox on one of the listed domains (local part as the server allows it).
export function onListedDomain(address: string, list: DomainList): boolean {
  const at = address.lastIndexOf('@');
  if (at < 1 || !/^[a-z0-9][a-z0-9._-]*$/.test(address.slice(0, at))) return false;
  const domain = address.slice(at + 1);
  return list.domains.some(item => item.name === domain);
}
