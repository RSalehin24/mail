import { useState } from 'react';
import { Box, Chip, IconButton, Stack, Tooltip, Typography } from '@mui/material';
import CheckRounded from '@mui/icons-material/CheckRounded';
import CloudOutlined from '@mui/icons-material/CloudOutlined';
import ContentCopyRounded from '@mui/icons-material/ContentCopyRounded';
import RefreshRounded from '@mui/icons-material/RefreshRounded';
import SendOutlined from '@mui/icons-material/SendOutlined';
import type { DomainRecord } from './domains';

const STEPS = [
  { icon: CloudOutlined, label: 'Cloudflare', hint: 'Add the Cloudflare records in Cloudflare DNS' },
  { icon: SendOutlined, label: 'Brevo', hint: 'Authenticate the domain in Brevo, then add its DKIM record in Cloudflare DNS' },
  { icon: RefreshRounded, label: 'Check Again', hint: 'Run the check again once the records are published' },
] as const;
const WHERE: Record<string, string> = { cloudflare_dns: 'Cloudflare', brevo: 'Brevo' };

function RecordRow({ record }: { record: DomainRecord }) {
  const [copied, setCopied] = useState(false);
  function copy() {
    void navigator.clipboard.writeText(record.value).then(() => setCopied(true)).catch(() => setCopied(false));
    window.setTimeout(() => setCopied(false), 2500);
  }
  return <Stack direction="row" sx={{ alignItems: 'center', gap: 1, py: 0.75, minHeight: 48, borderTop: '1px solid', borderColor: 'divider', '&:first-of-type': { borderTop: 0 } }}>
    <Tooltip describeChild title={`Add in ${WHERE[record.where] ?? record.where}`}><Chip size="small" label={record.type} tabIndex={0}/></Tooltip>
    <Box sx={{ minWidth: 0, flex: 1 }}>
      <Typography variant="body2" className="keep-case" sx={{ overflowWrap: 'anywhere', fontWeight: 500 }}>{record.name}</Typography>
      <Typography variant="body2" component="code" color="text.secondary" sx={{ overflowWrap: 'anywhere', fontFamily: 'ui-monospace, SFMono-Regular, Menlo, monospace' }}>
        {record.priority !== undefined ? `${record.priority} ` : ''}{record.value}
      </Typography>
    </Box>
    <Tooltip title={copied ? 'Copied' : 'Copy'}>
      <IconButton size="small" aria-label={`Copy ${record.type} value for ${record.name}`} onClick={copy}>{copied ? <CheckRounded fontSize="small"/> : <ContentCopyRounded fontSize="small"/>}</IconButton>
    </Tooltip>
  </Stack>;
}

// What to publish for each failing check: three steps as icons, then the records with copy buttons.
export function DomainRecords({ records }: { records: DomainRecord[] }) {
  return <Stack spacing={1.5} sx={{ pt: 1 }}>
    <Stack direction="row" component="ol" sx={{ m: 0, p: 0, listStyle: 'none', flexWrap: 'wrap', columnGap: 2.5, rowGap: 1 }} aria-label="Steps">
      {STEPS.map((step, index) => <Tooltip key={step.label} title={step.hint}>
        <Stack component="li" direction="row" spacing={0.75} tabIndex={0} sx={{ alignItems: 'center', cursor: 'help' }}>
          <Typography variant="caption" color="text.secondary">{index + 1}</Typography>
          <step.icon fontSize="small" sx={{ color: 'primary.main' }}/>
          <Typography variant="body2">{step.label}</Typography>
        </Stack>
      </Tooltip>)}
    </Stack>
    {records.length > 0 && <Box sx={{ px: 1.5, borderRadius: 1, bgcolor: 'var(--surface-low)', border: '1px solid', borderColor: 'divider' }}>
      {records.map(record => <RecordRow key={`${record.check}-${record.name}`} record={record}/>)}
    </Box>}
  </Stack>;
}
