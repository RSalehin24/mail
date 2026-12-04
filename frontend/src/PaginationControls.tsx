import { useEffect, useId, useState } from 'react';
import { Icon, type IconName } from './icons';

export function usePagination<T>(items: T[], resetKey = '') {
  const [page, setPage] = useState(0);
  const [size, setSize] = useState(10);
  const current = Math.min(page, Math.max(0, Math.ceil(items.length / size) - 1));
  useEffect(() => { setPage(0); }, [resetKey]);
  useEffect(() => { if (page !== current) setPage(current); }, [page, current]);
  return { rows: items.slice(current * size, (current + 1) * size), controls: <PaginationControls count={items.length} page={current} size={size} onPage={setPage} onSize={value => { setSize(value); setPage(0); }}/> };
}

const PAGE_SIZES = [5, 10, 20, 50];
const BOUNDARY = 2;
const SIBLINGS = 1;

// Page numbers to show (0-based), with `null` for a gap: the first and last two, and one either side of the current.
export function pageItems(page: number, pages: number): (number | null)[] {
  const shown = new Set<number>();
  for (let index = 0; index < pages; index++) {
    const edge = index < BOUNDARY || index >= pages - BOUNDARY;
    if (edge || Math.abs(index - page) <= SIBLINGS) shown.add(index);
  }
  const items: (number | null)[] = [];
  let previous = -1;
  for (const index of [...shown].sort((left, right) => left - right)) {
    if (index - previous === 2) items.push(index - 1);
    else if (index - previous > 2) items.push(null);
    items.push(index);
    previous = index;
  }
  return items;
}

function Step({ label, icon, target, disabled, onPage }: { label: string; icon: IconName; target: number; disabled: boolean; onPage: (page: number) => void }) {
  return <button type="button" className="icon-btn small" aria-label={label} disabled={disabled} onClick={() => onPage(target)}><Icon name={icon} size={20}/></button>;
}

// Hidden while everything fits on the smallest page, so empty and short lists show no "0–0 of 0" controls.
export function PaginationControls({ count, page, size, onPage, onSize }: { count: number; page: number; size: number; onPage: (page: number) => void; onSize: (size: number) => void }) {
  const id = useId();
  if (count <= PAGE_SIZES[0]) return null;
  const pages = Math.max(1, Math.ceil(count / size));
  const last = pages - 1;
  return <div className="table-pagination">
    <div className="row" style={{ ['--gap' as string]: '16px' }}>
      <label className="row" htmlFor={id}>Rows per page:
        <select id={id} value={size} onChange={event => onSize(Number(event.target.value))}>{PAGE_SIZES.map(option => <option key={option} value={option}>{option}</option>)}</select>
      </label>
      <span className="number">{page * size + 1}–{Math.min(count, (page + 1) * size)} of {count}</span>
    </div>
    <nav className="pagination" aria-label="Pages">
      <Step label="Go to first page" icon="FirstPageRounded" target={0} disabled={page === 0} onPage={onPage}/>
      <Step label="Go to previous page" icon="ChevronLeftRounded" target={page - 1} disabled={page === 0} onPage={onPage}/>
      {pageItems(page, pages).map((item, index) => item === null ? <span key={`gap-${index}`} className="muted page-gap" aria-hidden>…</span>
        : <button key={item} type="button" className="page-number" aria-current={item === page ? 'page' : undefined} aria-label={item === page ? `page ${item + 1}` : `Go to page ${item + 1}`} onClick={() => onPage(item)}>{item + 1}</button>)}
      <Step label="Go to next page" icon="ChevronRightRounded" target={page + 1} disabled={page === last} onPage={onPage}/>
      <Step label="Go to last page" icon="LastPageRounded" target={last} disabled={page === last} onPage={onPage}/>
    </nav>
  </div>;
}
