import type { ReactNode } from 'react';

interface Row { key: string; cells: ReactNode[] }
interface Props { columns: string[]; rows: Row[]; empty: string; footer?: ReactNode; widths?: string[]; wideFirst?: boolean }

// A table on wide screens and stacked cards below 960 px. `wideFirst`: on phones the first cell (an address)
// gets its own full-width line and the rest sit side by side without labels.
export function AdminTable({ columns, rows, empty, footer, widths, wideFirst = false }: Props) {
  return <div className="panel flush">
    <div className="desktop-table table-wrap">
      <table className="data-table mailbox-table" style={widths && { tableLayout: 'fixed' }}>
        {widths && <colgroup>{widths.map((width, index) => <col key={columns[index] ?? width} style={{ width }}/>)}</colgroup>}
        <thead><tr>{columns.map(label => <th key={label} scope="col">{label}</th>)}</tr></thead>
        <tbody>{rows.map(row => <tr key={row.key}>{row.cells.map((cell, index) => <td key={columns[index]}>{cell}</td>)}</tr>)}</tbody>
      </table>
    </div>
    <div className="mailbox-cards">{rows.map(row => wideFirst ? <WideCard key={row.key} row={row} columns={columns}/> : <LabelledCard key={row.key} row={row} columns={columns}/>)}</div>
    {!rows.length && <p className="empty muted" style={{ padding: 32, textAlign: 'center' }}>{empty}</p>}
    {footer}
  </div>;
}

function WideCard({ row, columns }: { row: Row; columns: string[] }) {
  return <div className="card-row stack" style={{ ['--gap' as string]: '12px' }}>
    <div style={{ fontWeight: 500, overflowWrap: 'anywhere' }}>{row.cells[0]}</div>
    <div className="row spread">{row.cells.slice(1).map((cell, index) => <div key={columns[index + 1]}>{cell}</div>)}</div>
  </div>;
}

function LabelledCard({ row, columns }: { row: Row; columns: string[] }) {
  return <div className="card-row" style={{ display: 'grid', gridTemplateColumns: 'repeat(2, minmax(0, 1fr))', gap: 16 }}>
    {row.cells.map((cell, index) => <div key={columns[index]} style={{ overflowWrap: 'anywhere', gridColumn: index === row.cells.length - 1 && index % 2 === 0 ? '1 / -1' : undefined }}>
      <span className="small muted">{columns[index]}</span><div>{cell}</div>
    </div>)}
  </div>;
}
