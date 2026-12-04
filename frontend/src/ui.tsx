import { useId, useState, type MouseEvent, type ReactNode } from 'react';
import { Icon, type IconName } from './icons';
import { Button, Meter, type Tone } from './kit';
import { Tooltip } from './overlays';
import { navigate } from './navigation';

export type { Tone } from './kit';

// A coloured dot plus a text label: status without heavy chips.
export function StatusDot({ tone, label }: { tone: Tone; label: string }) {
  return <span className={`status tone-${tone}`}><span className="dot" aria-hidden/><span>{label}</span></span>;
}

const SEVERITY_ICON: Partial<Record<Tone, IconName>> = { warning: 'WarningAmberRounded', error: 'ErrorOutlineRounded' };

// A number with its meaning: severity is a coloured edge plus an icon (never colour alone), `meter` draws a usage bar.
export function StatCard({ label, value, detail, tone = 'neutral', to, meter }: { label: string; value: ReactNode; detail?: ReactNode; tone?: Tone; to?: string; meter?: number }) {
  const severity = SEVERITY_ICON[tone];
  const className = ['stat-card', severity ? `edge-${tone}` : ''].filter(Boolean).join(' ');
  const body = <>
    <div className="row spread nowrap"><span className="stat-label">{label}</span>{severity && <Icon name={severity} size={18} className={`tone-text-${tone}`}/>}</div>
    <p className={`stat-value ${tone === 'neutral' ? '' : `tone-text-${tone}`}`}>{value}</p>
    {meter !== undefined && <Meter value={meter} label={`${label} usage`} tone={tone}/>}
    {detail && <p className="small muted" style={{ marginTop: 6 }}>{detail}</p>}
  </>;
  return to ? <a href={to} className={className} onClick={(event: MouseEvent) => { event.preventDefault(); navigate(to); }}>{body}</a>
    : <div className={className}>{body}</div>;
}

export function StatGrid({ children, columns = 4 }: { children: ReactNode; columns?: number }) {
  return <div className="stat-grid" style={{ ['--columns' as string]: columns }}>{children}</div>;
}

export function PageHeader({ title, subtitle, action, badge, titleHint }: { title: string; subtitle?: string; action?: ReactNode; badge?: ReactNode; titleHint?: string }) {
  const heading = <h1 className={title.includes('@') ? 'keep-case' : undefined} tabIndex={titleHint ? 0 : undefined}>{title}</h1>;
  return <div className="page-header">
    <div style={{ minWidth: 0 }}>
      <div className="row" style={{ ['--gap' as string]: '10px' }}>{titleHint ? <Tooltip title={titleHint} placement="right">{heading}</Tooltip> : heading}{badge}</div>
      {subtitle && <p className="page-subtitle muted">{subtitle}</p>}
    </div>
    {action}
  </div>;
}

const BADGE_ICON: Record<Tone, IconName> = { success: 'CheckCircleOutlineRounded', error: 'ErrorOutlineRounded', warning: 'WarningAmberRounded', neutral: 'ScheduleRounded' };

// An icon and a one-word state; the detail (an error, an ID) belongs in the tooltip the caller wraps around it.
export function StatusBadge({ tone, label }: { tone: Tone; label: string }) {
  return <span className="status"><Icon name={BADGE_ICON[tone]} size={18} className={`tone-text-${tone}`}/><span>{label}</span></span>;
}

// A bare coloured dot whose meaning is in its hover text and its accessible name, so it is never colour alone.
export function StateDot({ tone, label }: { tone: Tone; label: string }) {
  return <Tooltip title={label} placement="right"><span role="img" aria-label={label} tabIndex={0} className={`dot help tone-${tone}`} style={{ width: 10, height: 10 }}/></Tooltip>;
}

// Label above value pairs for facts such as a schedule or a timestamp; replaces loose "a · b · c" lines.
export function InfoList({ items, centered = false }: { items: { label: string; value: ReactNode }[]; centered?: boolean }) {
  return <dl className="info-list" style={centered ? { textAlign: 'center' } : undefined}>
    {items.map(item => <div key={item.label} style={{ minWidth: 0 }}><dt>{item.label}</dt><dd>{item.value}</dd></div>)}
  </dl>;
}

// One checked thing per row: name and detail on the left, state and age on the right.
export function StatusRow({ title, hint, tone, status, detail, meta }: { title: string; hint?: string; tone: Tone; status: string; detail?: ReactNode; meta?: string }) {
  const state = <StatusDot tone={tone} label={status}/>;
  const name = <span style={{ fontWeight: 500 }} className={hint ? 'help' : undefined} tabIndex={hint ? 0 : undefined}>{title}</span>;
  return <div className="status-row">
    <div style={{ minWidth: 0 }}>
      {hint ? <Tooltip title={hint} placement="right">{name}</Tooltip> : name}
      {detail && <p className="small muted">{detail}</p>}
    </div>
    {meta ? <Tooltip title={meta} placement="left"><span tabIndex={0} className="help">{state}</span></Tooltip> : state}
  </div>;
}

function useCopy(value: string): ['idle' | 'copied' | 'failed', () => void] {
  const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle');
  function copy() {
    void navigator.clipboard.writeText(value).then(() => setState('copied')).catch(() => setState('failed'));
    window.setTimeout(() => setState('idle'), 2500);
  }
  return [state, copy];
}

// A shell command with a copy button; the tooltip confirms the copy so no toast is needed.
export function CommandBlock({ label, command, showLabel = true }: { label: string; command: string; showLabel?: boolean }) {
  const [state, copy] = useCopy(command);
  return <div className="stack" style={{ ['--gap' as string]: '4px' }}>
    {showLabel && <span className="small muted">{label}</span>}
    <div className="code-block">
      <code>{command}</code>
      <Tooltip title={state === 'copied' ? 'Copied' : state === 'failed' ? 'Copy failed' : 'Copy command'}>
        <button type="button" className="icon-btn small" aria-label={`Copy command: ${label}`} onClick={copy}><Icon name={state === 'copied' ? 'CheckRounded' : 'ContentCopyRounded'} size={18}/></button>
      </Tooltip>
    </div>
  </div>;
}

// Content the reader can hide once they know it; the heading stays so it can be shown again.
export function Disclosure({ title, summary, children }: { title: string; summary?: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  return <section className="panel" style={{ padding: 16 }}>
    <div className="row spread nowrap">
      <div style={{ minWidth: 0 }}><h2 style={{ fontSize: '1rem' }}>{title}</h2>{summary && <span className="small muted">{summary}</span>}</div>
      <Button kind="quiet" small aria-label={`${open ? 'Hide' : 'Show'} ${title}`} aria-expanded={open} aria-controls={id} end={open ? 'ExpandLessRounded' : 'ExpandMoreRounded'} onClick={() => setOpen(!open)}>{open ? 'Hide' : 'Show'}</Button>
    </div>
    {open && <div id={id} className="stack" style={{ paddingTop: 16 }}>{children}</div>}
  </section>;
}

// A titled panel with an optional action on the right; the one container every page section uses.
export function Section({ title, action, danger = false, children }: { title: string; action?: ReactNode; danger?: boolean; children?: ReactNode }) {
  return <section className={danger ? 'panel danger' : 'panel'}>
    <div className="panel-head" style={children ? undefined : { marginBottom: 0 }}><h2>{title}</h2>{action}</div>
    {children}
  </section>;
}

// A fact on the left and its value on the right, optionally copyable; rows are separated by hairlines.
export function CopyRow({ label, value, copyLabel }: { label: string; value: string; copyLabel?: string }) {
  const [state, copy] = useCopy(value);
  return <div className="copy-row">
    <span className="muted" style={{ flexShrink: 0 }}>{label}</span>
    <div className="row nowrap" style={{ ['--gap' as string]: '4px' }}>
      <span style={{ overflowWrap: 'anywhere', textAlign: 'right' }}>{value}</span>
      {copyLabel && <Tooltip title={state === 'copied' ? 'Copied' : 'Copy'}>
        <button type="button" className="icon-btn small" aria-label={copyLabel} onClick={copy}><Icon name={state === 'copied' ? 'CheckRounded' : 'ContentCopyRounded'} size={18}/></button>
      </Tooltip>}
    </div>
  </div>;
}

// Short labelled facts in a list: an icon, a bold lead-in and one or two lines. Replaces paragraphs of instructions.
export function NoteList({ notes }: { notes: { icon: IconName; label: string; text: string }[] }) {
  return <ul className="note-list">{notes.map(note => <li key={note.label}>
    <Icon name={note.icon}/>
    <div style={{ minWidth: 0 }}><p style={{ fontWeight: 500 }}>{note.label}</p><p className="muted">{note.text}</p></div>
  </li>)}</ul>;
}
