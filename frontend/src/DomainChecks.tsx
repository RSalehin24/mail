import { Icon, type IconName } from './icons';
import { Tooltip } from './overlays';
import type { CheckState, DomainCheck } from './domains';

// Routing is not checked: every domain receives mail directly (D-200). Server shows only when it fails.
const CHECKS = [
  { key: 'mx', label: 'MX', what: 'MX points to the mail server' },
  { key: 'spf', label: 'SPF', what: 'SPF includes Brevo' },
  { key: 'dkim', label: 'DKIM', what: 'Brevo DKIM key published' },
  { key: 'dmarc', label: 'DMARC', what: 'DMARC policy (does not block)' },
  { key: 'server', label: 'Server', what: 'The mail server serves this domain' },
] as const;
const ICON: Record<CheckState, IconName> = { ok: 'CheckCircleOutlineRounded', fail: 'ErrorOutlineRounded', unknown: 'HelpOutlineRounded' };
const COLOR: Record<CheckState, string> = { ok: 'tone-text-success', fail: 'tone-text-error', unknown: 'tone-text-neutral' };
const REASONS: Record<string, string> = {
  record_missing: 'record missing', missing_include: 'missing include:spf.brevo.com', wrong_target: 'points elsewhere',
  multiple_records: 'more than one record', lookup_failed: 'DNS lookup failed', inherited: 'inherited from the primary domain',
};

const WORDS: Record<CheckState, string> = { ok: 'OK', fail: 'Failed', unknown: 'Unknown' };

function hint(what: string, check: DomainCheck): string {
  const reason = check.reason ? REASONS[check.reason] ?? check.reason.replaceAll('_', ' ') : '';
  const state = check.state === 'unknown' && !check.reason ? 'Not checked yet' : WORDS[check.state] ?? check.state;
  return `${what}: ${[state, reason].filter(Boolean).join(', ')}`;
}

export function DomainChecks({ checks }: { checks: Record<string, DomainCheck> }) {
  const shown = CHECKS.filter(item => item.key !== 'server' || checks.server?.state === 'fail');
  return <div className="row" style={{ ['--gap' as string]: '8px 16px' }}>
    {shown.map(item => {
      const check: DomainCheck = checks[item.key] ?? { state: 'unknown' };
      return <Tooltip key={item.key} title={hint(item.what, check)}>
        <span tabIndex={0} role="img" aria-label={`${item.label}: ${check.state}`} className="status help">
          <Icon name={ICON[check.state] ?? 'HelpOutlineRounded'} size={18} className={COLOR[check.state] ?? 'tone-text-neutral'}/>
          <span aria-hidden>{item.label}</span>
        </span>
      </Tooltip>;
    })}
  </div>;
}

export function hasFailure(checks: Record<string, DomainCheck>): boolean {
  return Object.values(checks).some(check => check.state === 'fail');
}
