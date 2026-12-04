import { useId, useRef, type ButtonHTMLAttributes, type KeyboardEvent, type ReactNode, type Ref } from 'react';
import { Icon, type IconName } from './icons';
import { Tooltip } from './overlays';

// The small component kit the UI is built from (D-225): native elements, classes from styles.css.

export type Tone = 'success' | 'warning' | 'error' | 'neutral';

type ButtonKind = 'outlined' | 'primary' | 'danger' | 'quiet';
interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> { kind?: ButtonKind; small?: boolean; block?: boolean; icon?: IconName; end?: IconName }

export function Button({ kind = 'outlined', small, block, icon, end, className, children, type = 'button', ...rest }: ButtonProps) {
  const classes = ['btn', kind === 'outlined' ? '' : kind, small ? 'small' : '', block ? 'block' : '', className ?? ''].filter(Boolean).join(' ');
  return <button type={type} className={classes} {...rest}>
    {icon && <Icon name={icon} size={18}/>}{children}{end && <Icon name={end} size={18}/>}
  </button>;
}

interface IconButtonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'children'> { label: string; icon: IconName; hint?: string; danger?: boolean; small?: boolean; busy?: boolean }

// An icon-only button always has a name and a tooltip; a disabled one keeps its tooltip reachable.
export function IconButton({ label, icon, hint, danger, small, busy, className, type = 'button', disabled, ...rest }: IconButtonProps) {
  const classes = ['icon-btn', danger ? 'danger' : '', small ? 'small' : '', className ?? ''].filter(Boolean).join(' ');
  const button = <button type={type} className={classes} aria-label={label} aria-busy={busy || undefined} disabled={disabled} {...rest}>
    {busy ? <span className="spinner" role="img" aria-label="Working"/> : <Icon name={icon} size={small ? 18 : 22}/>}
  </button>;
  // The wrapper is always there, so toggling `disabled` keeps the same button (and keyboard focus).
  return <Tooltip title={hint ?? label}><span tabIndex={disabled ? 0 : undefined} className="row">{button}</span></Tooltip>;
}

interface FieldProps {
  label: string; value: string; onChange: (value: string) => void;
  type?: string; hint?: ReactNode; error?: boolean; disabled?: boolean; autoComplete?: string; placeholder?: string;
  multiline?: number; end?: ReactNode; inputRef?: Ref<HTMLInputElement>; className?: string; autoFocus?: boolean; maxLength?: number;
}

export function Field({ label, value, onChange, type = 'text', hint, error, disabled, autoComplete, placeholder, multiline, end, inputRef, className, autoFocus, maxLength }: FieldProps) {
  const id = useId();
  const hintId = hint ? `${id}-hint` : undefined;
  const common = { id, value, disabled, placeholder, autoFocus, maxLength, 'aria-invalid': error || undefined, 'aria-describedby': hintId };
  return <div className={['field', error ? 'invalid' : '', disabled ? 'disabled' : '', className ?? ''].filter(Boolean).join(' ')}>
    <label className="field-label" htmlFor={id}>{label}</label>
    <div className="field-box">
      {multiline ? <textarea rows={multiline} autoComplete={autoComplete} onChange={event => onChange(event.target.value)} {...common}/>
        : <input ref={inputRef} type={type} autoComplete={autoComplete} onChange={event => onChange(event.target.value)} {...common}/>}
      {end && <span className="adornment">{end}</span>}
    </div>
    {hint && <span className="field-hint" id={hintId}>{hint}</span>}
  </div>;
}

export interface Option { value: string; label: string; disabled?: boolean }

export function SelectField({ label, value, onChange, options, disabled, hint, className }: { label: string; value: string; onChange: (value: string) => void; options: Option[]; disabled?: boolean; hint?: ReactNode; className?: string }) {
  const id = useId();
  const hintId = hint ? `${id}-hint` : undefined;
  return <div className={['field', disabled ? 'disabled' : '', className ?? ''].filter(Boolean).join(' ')}>
    <label className="field-label" htmlFor={id}>{label}</label>
    <div className="field-box">
      <select id={id} value={value} disabled={disabled} aria-describedby={hintId} onChange={event => onChange(event.target.value)}>
        {options.map(option => <option key={option.value} value={option.value} disabled={option.disabled}>{option.label}</option>)}
      </select>
      <Icon name="ArrowDropDownRounded" className="select-arrow"/>
    </div>
    {hint && <span className="field-hint" id={hintId}>{hint}</span>}
  </div>;
}

export function Checkbox({ label, checked, onChange, disabled }: { label: ReactNode; checked: boolean; onChange: (checked: boolean) => void; disabled?: boolean }) {
  return <label className="check"><input type="checkbox" checked={checked} disabled={disabled} onChange={event => onChange(event.target.checked)}/><span>{label}</span></label>;
}

export function Switch({ label, checked, onChange, disabled }: { label: ReactNode; checked: boolean; onChange: (checked: boolean) => void; disabled?: boolean }) {
  return <label className="switch"><input type="checkbox" role="switch" checked={checked} disabled={disabled} onChange={event => onChange(event.target.checked)}/><span>{label}</span></label>;
}

export interface TabItem { value: string; label: string }

// Arrow keys move between tabs; ids follow `prefix-value` so panels can point back.
export function Tabs({ value, onChange, items, label, prefix }: { value: string; onChange: (value: string) => void; items: TabItem[]; label: string; prefix?: string }) {
  const list = useRef<HTMLDivElement>(null);
  function move(event: KeyboardEvent, index: number) {
    const target = { ArrowRight: index + 1, ArrowLeft: index - 1, Home: 0, End: items.length - 1 }[event.key];
    if (target === undefined) return;
    event.preventDefault();
    const position = (target + items.length) % items.length;
    onChange(items[position].value);
    list.current?.querySelectorAll<HTMLButtonElement>('[role=tab]')[position]?.focus();
  }
  return <div className="tabs" role="tablist" aria-label={label} ref={list}>
    {items.map((item, index) => <button key={item.value} type="button" role="tab" className="tab" id={prefix ? `${prefix}-${item.value}` : undefined}
      aria-controls={prefix ? `${prefix}-panel-${item.value}` : undefined} aria-selected={item.value === value} tabIndex={item.value === value ? 0 : -1}
      onClick={() => onChange(item.value)} onKeyDown={event => move(event, index)}>{item.label}</button>)}
  </div>;
}

export function Chip({ label, tone = 'neutral', icon, solid, className }: { label: ReactNode; tone?: Tone; icon?: IconName; solid?: boolean; className?: string }) {
  return <span className={['chip', `tone-${tone}`, solid ? 'solid' : '', className ?? ''].filter(Boolean).join(' ')}>{icon && <Icon name={icon} size={14}/>}{label}</span>;
}

const ALERT_ICON: Record<'success' | 'warning' | 'error', IconName> = { success: 'CheckCircleOutlineRounded', warning: 'WarningAmberRounded', error: 'ErrorOutlineRounded' };

// Info boxes carry no icon (owner); warnings and errors do, and errors are announced.
export function Alert({ tone = 'info', children, action, className }: { tone?: 'info' | 'success' | 'warning' | 'error'; children: ReactNode; action?: ReactNode; className?: string }) {
  return <div className={['alert', `tone-${tone}`, className ?? ''].filter(Boolean).join(' ')} role={tone === 'error' || tone === 'warning' ? 'alert' : undefined}>
    {tone !== 'info' && <Icon name={ALERT_ICON[tone]} size={20}/>}
    <div className="alert-body">{children}</div>
    {action && <div className="alert-action">{action}</div>}
  </div>;
}

export function Skeleton({ short }: { short?: boolean }) { return <div className={short ? 'skeleton short' : 'skeleton'} aria-hidden/>; }

export function Meter({ value, label, tone }: { value: number; label: string; tone?: Tone }) {
  const bounded = Math.min(100, Math.max(0, value));
  return <div className={tone && tone !== 'neutral' && tone !== 'success' ? `meter tone-${tone}` : 'meter'} role="progressbar" aria-label={label}
    aria-valuenow={Math.round(bounded)} aria-valuemin={0} aria-valuemax={100}><span style={{ width: `${bounded}%` }}/></div>;
}
