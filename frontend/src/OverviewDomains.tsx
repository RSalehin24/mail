import { hasFailure } from './DomainChecks';
import type { DomainList, MailDomain } from './domains';
import { Icon } from './icons';
import { Button, Chip } from './kit';
import { navigate } from './navigation';
import { Tooltip } from './overlays';
import { Section, StatusBadge, type Tone } from './ui';

// One word per domain: live, waiting for DNS or Brevo, or needing a look.
function health(domain: MailDomain): { tone: Tone; label: string; hint: string } {
  if (domain.setup === 'failed') return { tone: 'error', label: 'Setup Failed', hint: domain.setup_error };
  if (domain.state === 'active' && !hasFailure(domain.checks)) return { tone: 'success', label: 'Active', hint: 'Every check passes' };
  if (domain.setup === 'publishing' || domain.setup === 'authenticating') return { tone: 'neutral', label: 'Setting Up', hint: 'Records are being published' };
  return { tone: 'warning', label: domain.state === 'active' ? 'Check Needed' : 'Pending', hint: 'Open Domains to see which check fails' };
}

// The Overview's domains: each with its state and mailbox count, linking to the Domains page.
export function OverviewDomains({ list }: { list: DomainList }) {
  return <Section title="Domains" action={<Button small onClick={() => navigate('/domains')}>Manage Domains</Button>}>
    <ul className="overview-domains">
      {list.domains.map(domain => {
        const state = health(domain);
        return <li key={domain.name}>
          <Icon name="LanguageRounded" size={18} className="tone-text-neutral"/>
          <span className="keep-case overview-domain-name">{domain.name}</span>
          {domain.primary && <Chip label="Primary"/>}
          <span className="grow"/>
          <Tooltip title={`${domain.mailboxes} mailboxes`}><span tabIndex={0} className="status help"><Icon name="MailOutlineRounded" size={18} className="tone-text-neutral"/><span>{domain.mailboxes}</span></span></Tooltip>
          <Tooltip title={state.hint}><span tabIndex={0} className="help"><StatusBadge tone={state.tone} label={state.label}/></span></Tooltip>
        </li>;
      })}
    </ul>
  </Section>;
}
