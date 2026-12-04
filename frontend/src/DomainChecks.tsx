import { Box, Stack, Tooltip, Typography } from '@mui/material';
import CheckCircleOutlineRounded from '@mui/icons-material/CheckCircleOutlineRounded';
import ErrorOutlineRounded from '@mui/icons-material/ErrorOutlineRounded';
import HelpOutlineRounded from '@mui/icons-material/HelpOutlineRounded';
import type { CheckState, DomainCheck } from './domains';

// Routing is not checked: every domain receives mail directly (D-200). Server shows only when it fails.
const CHECKS = [
  { key: 'mx', label: 'MX', what: 'MX points to the mail server' },
  { key: 'spf', label: 'SPF', what: 'SPF includes Brevo' },
  { key: 'dkim', label: 'DKIM', what: 'Brevo DKIM key published' },
  { key: 'dmarc', label: 'DMARC', what: 'DMARC policy (does not block)' },
  { key: 'server', label: 'Server', what: 'The mail server serves this domain' },
] as const;
const ICON = { ok: CheckCircleOutlineRounded, fail: ErrorOutlineRounded, unknown: HelpOutlineRounded } as const;
const COLOR: Record<CheckState, string> = { ok: 'success.main', fail: 'error.main', unknown: 'text.secondary' };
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
  return <Stack direction="row" sx={{ flexWrap: 'wrap', columnGap: 2, rowGap: 1 }}>
    {shown.map(item => {
      const check: DomainCheck = checks[item.key] ?? { state: 'unknown' };
      const Icon = ICON[check.state] ?? HelpOutlineRounded;
      return <Tooltip key={item.key} title={hint(item.what, check)}>
        <Box tabIndex={0} role="img" aria-label={`${item.label}: ${check.state}`} sx={{ display: 'inline-flex', alignItems: 'center', gap: 0.5, cursor: 'help' }}>
          <Icon sx={{ fontSize: 18, color: COLOR[check.state] ?? 'text.secondary' }}/>
          <Typography variant="body2" component="span" aria-hidden>{item.label}</Typography>
        </Box>
      </Tooltip>;
    })}
  </Stack>;
}

export function hasFailure(checks: Record<string, DomainCheck>): boolean {
  return Object.values(checks).some(check => check.state === 'fail');
}
