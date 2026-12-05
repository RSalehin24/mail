import { cloneElement, useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactElement, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { Icon, type IconName } from './icons';

type Placement = 'bottom' | 'right' | 'top' | 'left';
const GAP = 8;
const EDGE = 8;

// Where a floating box of `size` goes next to `anchor`, kept inside the viewport.
function place(anchor: DOMRect, size: { width: number; height: number }, placement: Placement) {
  const centreX = anchor.left + anchor.width / 2 - size.width / 2;
  const centreY = anchor.top + anchor.height / 2 - size.height / 2;
  const spots = {
    bottom: { left: centreX, top: anchor.bottom + GAP }, top: { left: centreX, top: anchor.top - size.height - GAP },
    right: { left: anchor.right + GAP, top: centreY }, left: { left: anchor.left - size.width - GAP, top: centreY },
  };
  const fits = (spot: { left: number; top: number }) => spot.top >= EDGE && spot.top + size.height <= innerHeight - EDGE
    && spot.left >= EDGE && spot.left + size.width <= innerWidth - EDGE;
  const order: Placement[] = [placement, 'bottom', 'top', 'right', 'left'];
  const chosen = spots[order.find(option => fits(spots[option])) ?? placement];
  return {
    left: Math.min(Math.max(chosen.left, EDGE), innerWidth - size.width - EDGE),
    top: Math.min(Math.max(chosen.top, EDGE), innerHeight - size.height - EDGE),
  };
}

export function useFloating(anchor: HTMLElement | null, open: boolean, placement: Placement) {
  const box = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState({ left: -9999, top: -9999 });
  useLayoutEffect(() => {
    if (!open || !anchor || !box.current) return;
    const update = () => {
      if (box.current) setPosition(place(anchor.getBoundingClientRect(), box.current.getBoundingClientRect(), placement));
    };
    update();
    addEventListener('scroll', update, true); addEventListener('resize', update);
    return () => { removeEventListener('scroll', update, true); removeEventListener('resize', update); };
  }, [anchor, open, placement]);
  return { box, position };
}

// The element keeps its own name and is described by the tooltip text, which stays in the page
// (hidden) so screen readers and checks reach the detail without hovering.
function described(child: ReactElement, id: string) {
  const own = (child.props as { 'aria-describedby'?: string })['aria-describedby'];
  return cloneElement(child as ReactElement<{ 'aria-describedby'?: string }>, { 'aria-describedby': [own, id].filter(Boolean).join(' ') });
}

// Detail on hover or focus of the element itself (owner: no info icons); empty titles show nothing.
export function Tooltip({ title, children, placement = 'bottom' }: { title: ReactNode; children: ReactElement; placement?: Placement }) {
  const [anchor, setAnchor] = useState<HTMLSpanElement | null>(null);
  const [open, setOpen] = useState(false);
  const id = useId();
  const present = title !== '' && title !== null && title !== undefined;
  const visible = open && present;
  const { box, position } = useFloating(anchor, visible, placement);
  return <>
    <span ref={setAnchor} className="tooltip-anchor" style={{ display: 'inline-flex', maxWidth: '100%' }}
      onMouseEnter={() => setOpen(true)} onMouseLeave={() => setOpen(false)} onFocus={() => setOpen(true)} onBlur={() => setOpen(false)}
      onKeyDown={event => { if (event.key === 'Escape' && visible) { event.stopPropagation(); setOpen(false); } }}>
      {present ? described(children, id) : children}
      {present && <span id={id} className="visually-hidden">{title}</span>}
    </span>
    {visible && createPortal(<div ref={box} role="tooltip" className="tooltip" style={position} aria-hidden>{title}</div>, document.body)}
  </>;
}

const FOCUSABLE = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

// Keeps Tab inside `container` and returns focus to where it was when the overlay closes. The
// opener is read during the first render, before an `autoFocus` field inside takes focus.
export function useFocusTrap(container: { current: HTMLElement | null }) {
  const [before] = useState(() => document.activeElement as HTMLElement | null);
  useEffect(() => {
    const first = container.current?.querySelector<HTMLElement>('[autofocus], input:not([disabled]), textarea, select') ?? container.current?.querySelector<HTMLElement>(FOCUSABLE);
    first?.focus();
    return () => before?.focus?.();
  }, [container, before]);
  return (event: KeyboardEvent) => {
    if (event.key !== 'Tab' || !container.current) return;
    const items = [...container.current.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(item => item.offsetParent !== null);
    if (!items.length) return;
    const [first, last] = [items[0], items[items.length - 1]];
    if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
    else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
  };
}

interface DialogProps { title: ReactNode; titleId?: string; onClose?: () => void; children: ReactNode; actions?: ReactNode; size?: 'narrow' | 'wide'; titleClassName?: string }

// A modal card (a bottom sheet on phones); Escape and the backdrop close it unless it is busy.
export function Dialog({ title, titleId, onClose, children, actions, size, titleClassName }: DialogProps) {
  const fallback = useId();
  const labelId = titleId ?? fallback;
  const paper = useRef<HTMLDivElement>(null);
  const trap = useFocusTrap(paper);
  useEffect(() => {
    const previous = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => { document.body.style.overflow = previous; };
  }, []);
  return createPortal(<div className="dialog" onKeyDown={event => { trap(event); if (event.key === 'Escape' && onClose) { event.stopPropagation(); onClose(); } }}>
    <div className="dialog-scrim" onClick={onClose} aria-hidden/>
    <div ref={paper} className={['dialog-paper', size ?? ''].filter(Boolean).join(' ')} role="dialog" aria-modal="true" aria-labelledby={labelId}>
      <h2 className={['dialog-title', titleClassName ?? ''].filter(Boolean).join(' ')} id={labelId}>{title}</h2>
      <div className="dialog-content">{children}</div>
      {actions && <div className="dialog-actions">{actions}</div>}
    </div>
  </div>, document.body);
}

// The phone navigation: a modal side panel; Escape or the backdrop closes it and focus returns to the opener.
export function Drawer({ label, onClose, children }: { label: string; onClose: () => void; children: ReactNode }) {
  const panel = useRef<HTMLElement>(null);
  const trap = useFocusTrap(panel);
  useEffect(() => {
    const close = (event: globalThis.KeyboardEvent) => { if (event.key === 'Escape') onClose(); };
    addEventListener('keydown', close);
    return () => removeEventListener('keydown', close);
  }, [onClose]);
  return createPortal(<div className="drawer" onKeyDown={trap}>
    <div className="drawer-scrim" onClick={onClose} aria-hidden/>
    <aside ref={panel} className="drawer-panel" role="dialog" aria-modal="true" aria-label={label}>{children}</aside>
  </div>, document.body);
}

export interface MenuEntry { label: string; icon?: IconName; onSelect: () => void; danger?: boolean; disabled?: boolean }

// A button that opens a list of actions below it; arrow keys move, Escape closes.
export function MenuButton({ label, icon = 'MoreHorizRounded', items }: { label: string; icon?: IconName; items: MenuEntry[] }) {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const { box, position } = useFloating(trigger.current, open, 'bottom');
  useEffect(() => {
    if (!open) return;
    box.current?.querySelector<HTMLButtonElement>('[role=menuitem]:not(:disabled)')?.focus();
    const outside = (event: MouseEvent) => {
      if (!box.current?.contains(event.target as Node) && !trigger.current?.contains(event.target as Node)) setOpen(false);
    };
    addEventListener('mousedown', outside);
    return () => removeEventListener('mousedown', outside);
  }, [open, box]);
  function keys(event: KeyboardEvent) {
    const entries = [...(box.current?.querySelectorAll<HTMLButtonElement>('[role=menuitem]:not(:disabled)') ?? [])];
    const index = entries.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === 'Escape') { setOpen(false); trigger.current?.focus(); }
    if (event.key === 'ArrowDown') { event.preventDefault(); entries[(index + 1) % entries.length]?.focus(); }
    if (event.key === 'ArrowUp') { event.preventDefault(); entries[(index - 1 + entries.length) % entries.length]?.focus(); }
    if (event.key === 'Home') { event.preventDefault(); entries[0]?.focus(); }
    if (event.key === 'End') { event.preventDefault(); entries.at(-1)?.focus(); }
    if (event.key === 'Tab') setOpen(false);
  }
  return <>
    <button ref={trigger} type="button" className="icon-btn" aria-label={label} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(value => !value)}>
      <Icon name={icon} size={22}/>
    </button>
    {open && createPortal(<div ref={box} role="menu" aria-label={label} className="menu" style={position} onKeyDown={keys}>
      {items.map(item => <button key={item.label} type="button" role="menuitem" className={item.danger ? 'menu-item danger' : 'menu-item'} disabled={item.disabled}
        onClick={() => { setOpen(false); trigger.current?.focus(); item.onSelect(); }}>{item.icon && <Icon name={item.icon}/>}{item.label}</button>)}
    </div>, document.body)}
  </>;
}

const TOAST_MILLISECONDS = { success: 9000, error: 15000 };

// One short message at the bottom; errors stay longer and are announced as alerts.
// Pointer or focus on it pauses the timer so it can be read.
export function Toast({ text, tone, onClose }: { text: string; tone: 'success' | 'error'; onClose: () => void }) {
  const [paused, setPaused] = useState(false);
  useEffect(() => {
    if (paused) return;
    const timer = window.setTimeout(onClose, TOAST_MILLISECONDS[tone]);
    return () => window.clearTimeout(timer);
  }, [text, tone, onClose, paused]);
  return createPortal(<div className={`toast tone-${tone}`} role={tone === 'error' ? 'alert' : 'status'}
    onMouseEnter={() => setPaused(true)} onMouseLeave={() => setPaused(false)} onFocus={() => setPaused(true)} onBlur={() => setPaused(false)}>
    <span>{text}</span>
    <button type="button" className="icon-btn" aria-label="Close" onClick={onClose}><Icon name="CloseRounded" size={18}/></button>
  </div>, document.body);
}
