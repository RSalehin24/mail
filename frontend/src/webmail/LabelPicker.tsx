import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { change, type Label, type Message } from './api';
import { labelColor, labelTags } from './people';
import { LabelTag } from './Sidebar';
import { Icon } from '../icons';
import { useFloating } from '../overlays';

/** What a label name may hold (it is an IMAP keyword): letters, digits, dot, dash, underscore. */
const LABEL_NAME = /^[A-Za-z0-9._-]{1,64}$/;
/** Labels shown before a search: the most used ones. */
const TOP = 5;

type Scope = 'mail' | 'sender';

interface PickerProps {
  message: Message; labels: Label[]; trigger: 'chip' | 'icon';
  onChanged: () => void; notify: (text: string, tone?: 'success' | 'error') => void;
}

/** Labelling from the top of an email (D-263): first what to label (This Mail, or All From the
 * sender, now and later), then the label; labels wait until that choice is made. The 5 most
 * used labels show; search finds any, and a new name can be created and applied. */
export function LabelPicker({ message, labels, trigger, onChanged, notify }: PickerProps) {
  const [open, setOpen] = useState(false);
  const [scope, setScope] = useState<Scope | null>(null);
  const [filter, setFilter] = useState('');
  const button = useRef<HTMLButtonElement>(null);
  const { box, position } = useFloating(button.current, open, 'bottom');
  const address = message.from[0]?.address?.toLowerCase() ?? '';
  const tags = useMemo(() => labelTags(labels), [labels]);
  const wanted = filter.trim().toLowerCase();
  const shown = wanted
    ? labels.filter(label => label.name.toLowerCase().includes(wanted))
    : [...labels].sort((left, right) => right.count - left.count || left.name.localeCompare(right.name)).slice(0, TOP);
  const exact = labels.some(label => label.name.toLowerCase() === wanted);
  const creatable = !!wanted && !exact && LABEL_NAME.test(filter.trim());
  useEffect(() => {
    if (!open) { setScope(null); setFilter(''); return; }
    box.current?.querySelector<HTMLInputElement>('input')?.focus();
    const outside = (event: MouseEvent) => {
      if (!box.current?.contains(event.target as Node) && !button.current?.contains(event.target as Node)) setOpen(false);
    };
    addEventListener('mousedown', outside);
    return () => removeEventListener('mousedown', outside);
  }, [open, box]);

  async function run(work: () => Promise<unknown>, done?: string) {
    try { await work(); if (done) notify(done); }
    catch (failure) { notify((failure as Error).message, 'error'); }
    finally { onChanged(); }
  }
  const isOn = (label: Label) => (scope === 'sender' ? label.senders.includes(address) : message.labels.includes(label.id));
  function apply(label: Label) {
    if (!scope) return;
    const on = isOn(label);
    if (scope === 'mail') {
      void run(() => change(`/messages/${message.id}/labels/${label.id}`, {}, on ? 'DELETE' : 'PUT'));
      return;
    }
    void run(async () => {
      if (on) return change(`/labels/${label.id}/senders`, { address }, 'DELETE');
      await change(`/labels/${label.id}/senders`, { address });
      if (!message.labels.includes(label.id)) await change(`/messages/${message.id}/labels/${label.id}`, {}, 'PUT');
    }, on ? `${label.name}: stopped for ${address}` : `${label.name}: all mail from ${address}`);
  }
  function create() {
    if (!scope) return;
    const name = filter.trim();
    void run(async () => {
      const { id } = await change<{ id: number }>('/labels', { name });
      if (scope === 'sender') await change(`/labels/${id}/senders`, { address });
      await change(`/messages/${message.id}/labels/${id}`, {}, 'PUT');
      setFilter('');
    }, scope === 'sender' ? `${name}: all mail from ${address}` : `Labelled ${name}`);
  }
  function keys(event: KeyboardEvent) {
    const rows = [...(box.current?.querySelectorAll<HTMLElement>('[data-row]:not([aria-disabled=true])') ?? [])];
    const index = rows.indexOf(document.activeElement as HTMLElement);
    if (event.key === 'Escape') { event.stopPropagation(); setOpen(false); button.current?.focus(); }
    if (event.key === 'ArrowDown') { event.preventDefault(); rows[Math.min(index + 1, rows.length - 1)]?.focus(); }
    if (event.key === 'ArrowUp') { event.preventDefault(); if (index <= 0) box.current?.querySelector<HTMLInputElement>('input')?.focus(); else rows[index - 1]?.focus(); }
  }
  const choices: { id: Scope; label: string }[] = [{ id: 'mail', label: 'This Mail' }, ...(address ? [{ id: 'sender' as const, label: `All From ${address}` }] : [])];
  return <>
    {trigger === 'chip'
      ? <button ref={button} type="button" className="wm-label-add" aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name="NewLabelOutlined" size={16}/>Label
      </button>
      : <button ref={button} type="button" className="icon-btn" aria-label="Labels" aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name="LabelOutlined" size={22}/>
      </button>}
    {open && createPortal(<div ref={box} role="dialog" aria-label="Label" className="menu wm-picker" style={position} onKeyDown={keys}>
      <input className="wm-picker-filter" type="text" placeholder="Find or Create a Label" aria-label="Find or Create a Label"
        value={filter} maxLength={64} onChange={event => setFilter(event.target.value)}
        onKeyDown={event => { if (event.key === 'Enter') { event.preventDefault(); if (creatable) create(); else if (shown.length === 1) apply(shown[0]); } }}/>
      <div role="radiogroup" aria-label="What to Label" className="wm-picker-scopes">
        {choices.map(choice => <button key={choice.id} type="button" role="radio" aria-checked={scope === choice.id} data-row
          className={scope === choice.id ? 'wm-scope selected keep-case' : 'wm-scope keep-case'} onClick={() => setScope(choice.id)}>
          <span className="wm-tick" aria-hidden>{scope === choice.id && <Icon name="CheckRounded" size={18}/>}</span>
          <span className="grow">{choice.label}</span>
        </button>)}
      </div>
      <hr className="divider"/>
      <ul className={scope ? 'wm-picker-list' : 'wm-picker-list waiting'} aria-label="Labels">
        {shown.map(label => {
          const on = !!scope && isOn(label);
          return <li key={label.id}>
            <button type="button" role="menuitemcheckbox" aria-checked={on} aria-disabled={!scope} data-row
              title={scope ? undefined : 'Choose This Mail or All From first'}
              className={on ? 'wm-picker-label on keep-case' : 'wm-picker-label keep-case'} onClick={() => apply(label)}>
              <span className="wm-tick" aria-hidden>{on && <Icon name="CheckRounded" size={18}/>}</span>
              <LabelTag tag={tags.get(label.id) ?? ''} color={labelColor(label.id)}/>
              <span className="grow">{label.name}</span>
            </button>
          </li>;
        })}
        {!shown.length && !creatable && <li className="small muted wm-picker-empty">{wanted && !LABEL_NAME.test(filter.trim()) ? 'Letters, digits, . - _' : 'No Labels'}</li>}
      </ul>
      {creatable && <button type="button" className="menu-item wm-picker-create keep-case" data-row aria-disabled={!scope}
        title={scope ? undefined : 'Choose This Mail or All From first'} onClick={create}>
        <Icon name="NewLabelOutlined"/>Create “{filter.trim()}”
      </button>}
    </div>, document.body)}
  </>;
}
