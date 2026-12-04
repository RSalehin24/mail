import { useState } from 'react';
import { Icon, type IconName } from './icons';
import { Tooltip } from './overlays';
import type { DomainRecord } from './domains';

const STEPS: { icon: IconName; label: string; hint: string }[] = [
  { icon: 'CloudOutlined', label: 'Cloudflare', hint: 'Add the Cloudflare records in Cloudflare DNS' },
  { icon: 'SendOutlined', label: 'Brevo', hint: 'Authenticate the domain in Brevo, then add its DKIM record in Cloudflare DNS' },
  { icon: 'RefreshRounded', label: 'Check Again', hint: 'Run the check again once the records are published' },
];
const WHERE: Record<string, string> = { cloudflare_dns: 'Cloudflare', brevo: 'Brevo' };

function RecordRow({ record }: { record: DomainRecord }) {
  const [copied, setCopied] = useState(false);
  function copy() {
    void navigator.clipboard.writeText(record.value).then(() => setCopied(true)).catch(() => setCopied(false));
    window.setTimeout(() => setCopied(false), 2500);
  }
  return <div className="copy-row" style={{ justifyContent: 'flex-start' }}>
    <Tooltip title={`Add in ${WHERE[record.where] ?? record.where}`}><span className="chip solid help" tabIndex={0}>{record.type}</span></Tooltip>
    <div className="grow">
      <p className="keep-case" style={{ overflowWrap: 'anywhere', fontWeight: 500 }}>{record.name}</p>
      <code className="muted" style={{ overflowWrap: 'anywhere', fontSize: 13 }}>{record.priority !== undefined ? `${record.priority} ` : ''}{record.value}</code>
    </div>
    <Tooltip title={copied ? 'Copied' : 'Copy'}>
      <button type="button" className="icon-btn small" aria-label={`Copy ${record.type} value for ${record.name}`} onClick={copy}><Icon name={copied ? 'CheckRounded' : 'ContentCopyRounded'} size={18}/></button>
    </Tooltip>
  </div>;
}

// What to publish for each failing check: three steps as icons, then the records with copy buttons.
export function DomainRecords({ records }: { records: DomainRecord[] }) {
  return <div className="stack" style={{ ['--gap' as string]: '12px', paddingTop: 8 }}>
    <ol className="row" style={{ margin: 0, padding: 0, listStyle: 'none', ['--gap' as string]: '8px 20px' }} aria-label="Steps">
      {STEPS.map((step, index) => <Tooltip key={step.label} title={step.hint}>
        <li tabIndex={0} className="status help"><span className="small muted">{index + 1}</span><Icon name={step.icon} size={18} className="tone-text-primary"/><span>{step.label}</span></li>
      </Tooltip>)}
    </ol>
    {records.length > 0 && <div style={{ padding: '0 12px', borderRadius: 'var(--radius)', background: 'var(--surface-low)', border: '1px solid var(--line)' }}>
      {records.map(record => <RecordRow key={`${record.check}-${record.name}`} record={record}/>)}
    </div>}
  </div>;
}
