import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { change, type Label, type Message } from './api';
import { labelColor, labelTags, personName } from './people';
import { LabelTag } from './Sidebar';
import { Icon } from '../icons';
import { useFloating } from '../overlays';

/** What a label name may hold (it is an IMAP keyword): letters, digits, dot, dash, underscore. */
const LABEL_NAME = /^[A-Za-z0-9._-]{1,64}$/;

interface PickerProps {
  message: Message; labels: Label[]; trigger: 'chip' | 'icon';
  onChanged: () => void; notify: (text: string, tone?: 'success' | 'error') => void;
}

/** Labels for the open message, in one place: the checkbox puts this email in a label at once;
 * Always makes the label take every email from the sender, now and from then on; typing
 * filters, and a name no label has can be created and applied in one step. */
export function LabelPicker({ message, labels, trigger, onChanged, notify }: PickerProps) {
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState('');
  const button = useRef<HTMLButtonElement>(null);
  const { box, position } = useFloating(button.current, open, 'bottom');
  const sender = message.from[0];
  const address = sender?.address?.toLowerCase() ?? '';
  const tags = useMemo(() => labelTags(labels), [labels]);
  const shown = labels.filter(label => label.name.toLowerCase().includes(filter.trim().toLowerCase()));
  const exact = labels.some(label => label.name.toLowerCase() === filter.trim().toLowerCase());
  const creatable = !!filter.trim() && !exact && LABEL_NAME.test(filter.trim());
  useEffect(() => {
    if (!open) return;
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
  const toggle = (label: Label) => {
    const on = message.labels.includes(label.id);
    void run(() => change(`/messages/${message.id}/labels/${label.id}`, {}, on ? 'DELETE' : 'PUT'));
  };
  const always = (label: Label) => {
    const set = label.senders.includes(address);
    void run(async () => {
      if (set) return change(`/labels/${label.id}/senders`, { address }, 'DELETE');
      await change(`/labels/${label.id}/senders`, { address });
      if (!message.labels.includes(label.id)) await change(`/messages/${message.id}/labels/${label.id}`, {}, 'PUT');
    }, set ? `${label.name}: stopped for ${address}` : `${label.name}: all mail from ${address}`);
  };
  const create = () => {
    const name = filter.trim();
    void run(async () => {
      const { id } = await change<{ id: number }>('/labels', { name });
      await change(`/messages/${message.id}/labels/${id}`, {}, 'PUT');
      setFilter('');
    }, `Labelled ${name}`);
  };
  function keys(event: KeyboardEvent) {
    const rows = [...(box.current?.querySelectorAll<HTMLElement>('[data-row]') ?? [])];
    const index = rows.indexOf(document.activeElement as HTMLElement);
    if (event.key === 'Escape') { event.stopPropagation(); setOpen(false); button.current?.focus(); }
    if (event.key === 'ArrowDown') { event.preventDefault(); rows[Math.min(index + 1, rows.length - 1)]?.focus(); }
    if (event.key === 'ArrowUp') { event.preventDefault(); if (index <= 0) box.current?.querySelector<HTMLInputElement>('input')?.focus(); else rows[index - 1]?.focus(); }
    if (event.key === 'Enter' && document.activeElement?.tagName === 'INPUT') {
      event.preventDefault();
      if (shown.length === 1 && !creatable) toggle(shown[0]); else if (creatable) create();
    }
  }
  return <>
    {trigger === 'chip'
      ? <button ref={button} type="button" className="wm-label-add" aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name="NewLabelOutlined" size={16}/>Label
      </button>
      : <button ref={button} type="button" className="icon-btn" aria-label="Labels" aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name="LabelOutlined" size={22}/>
      </button>}
    {open && createPortal(<div ref={box} role="dialog" aria-label="Label This Email" className="menu wm-picker" style={position} onKeyDown={keys}>
      <input className="wm-picker-filter" type="text" placeholder="Find or Create a Label" aria-label="Find or Create a Label"
        value={filter} maxLength={64} onChange={event => setFilter(event.target.value)}/>
      {sender && <div className="wm-picker-head small muted keep-case">
        <span>This Email</span><span>All From {personName(sender)}</span>
      </div>}
      <ul className="wm-picker-list">
        {shown.map(label => {
          const on = message.labels.includes(label.id);
          const auto = label.senders.includes(address);
          return <li key={label.id} className="wm-picker-row">
            <label className="wm-picker-label keep-case" data-row tabIndex={-1}
              onKeyDown={event => { if (event.key === ' ' || event.key === 'Enter') { event.preventDefault(); toggle(label); } }}>
              <input type="checkbox" className="wm-check" checked={on} tabIndex={-1} onChange={() => toggle(label)}/>
              <LabelTag tag={tags.get(label.id) ?? ''} color={labelColor(label.id)}/>
              <span className="grow">{label.name}</span>
            </label>
            {address && <button type="button" role="switch" aria-checked={auto} data-row className={auto ? 'wm-always on' : 'wm-always'}
              aria-label={`Always label mail from ${address} as ${label.name}`} title={auto ? `Every email from ${address} gets ${label.name}` : `Label every email from ${address} as ${label.name}`}
              onClick={() => always(label)}>Always</button>}
          </li>;
        })}
        {!shown.length && !creatable && <li className="small muted wm-picker-empty">{filter.trim() && !LABEL_NAME.test(filter.trim()) ? 'Letters, digits, . - _' : 'No Labels'}</li>}
      </ul>
      {creatable && <button type="button" className="menu-item wm-picker-create keep-case" data-row onClick={create}>
        <Icon name="NewLabelOutlined"/>Create “{filter.trim()}”
      </button>}
    </div>, document.body)}
  </>;
}
