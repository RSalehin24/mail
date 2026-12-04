import { useEffect, useId, useState } from 'react';
import { formatClock } from './format';

const WARNING_PERCENT = 75, CRITICAL_PERCENT = 90;
const RING_LENGTH = 377;
const NARROW_QUERY = '(max-width: 959px)';

// Green until a resource is nearly full, so the colour carries meaning instead of decoration.
function ringColor(percent?: number) {
  return percent !== undefined && percent >= CRITICAL_PERCENT ? 'var(--error)' : percent !== undefined && percent >= WARNING_PERCENT ? 'var(--warning)' : 'var(--primary)';
}
export function formatBytes(value?: number) { return value === undefined ? 'Unavailable' : `${(value / 1024 ** 3).toFixed(2)} GiB`; }
export interface ResourceSample { time: number; memory: number; cpu?: number }

function Ring({ percent, label, centre }: { percent?: number; label: string; centre: string }) {
  return <div style={{ position: 'relative', width: 150, height: 150, flexShrink: 0 }}>
    <svg viewBox="0 0 150 150" width="150" height="150" role="img" aria-label={label}>
      <circle cx="75" cy="75" r="60" fill="none" style={{ stroke: 'var(--surface-hover)' }} strokeWidth="14"/>
      <circle cx="75" cy="75" r="60" fill="none" style={{ stroke: ringColor(percent) }} strokeWidth="14" strokeDasharray={`${(percent ?? 0) / 100 * RING_LENGTH} ${RING_LENGTH}`} strokeLinecap="round" transform="rotate(-90 75 75)"/>
    </svg>
    <div style={{ position: 'absolute', inset: 0, display: 'grid', placeContent: 'center', textAlign: 'center' }}>
      <span className="stat-value number" style={{ fontSize: '1.75rem', margin: 0 }}>{centre}</span><span className="small muted">used</span>
    </div>
  </div>;
}

function RingPanel({ ring, metrics }: { ring: React.ReactNode; metrics: { label: string; value: string; color?: string }[] }) {
  return <div className="row" style={{ ['--gap' as string]: '24px', justifyContent: 'center' }}>
    {ring}
    <div className="stack grow" style={{ ['--gap' as string]: '12px', minWidth: 180 }}>{metrics.map(metric => <Metric key={metric.label} {...metric}/>)}</div>
  </div>;
}

export function MemoryRing({ used, available, total }: { used: number; available: number; total: number }) {
  const percent = 100 * Math.min(1, Math.max(0, used / total));
  return <RingPanel ring={<Ring percent={percent} centre={`${Math.round(percent)}%`} label={`Memory: ${formatBytes(used)} used and ${formatBytes(available)} available out of ${formatBytes(total)}`}/>}
    metrics={[{ label: 'Used', value: formatBytes(used), color: ringColor(percent) }, { label: 'Available', value: formatBytes(available) }, { label: 'Capacity', value: formatBytes(total) }]}/>;
}

export function CpuRing({ percent, cores }: { percent?: number; cores?: number }) {
  const waiting = percent === undefined;
  return <RingPanel ring={<Ring percent={percent} centre={waiting ? '—' : `${percent.toFixed(1)}%`} label={waiting ? 'CPU: waiting for readings' : `CPU: ${percent.toFixed(1)}% used`}/>}
    metrics={[{ label: 'Used', value: waiting ? 'Waiting…' : `${percent.toFixed(1)}%`, color: ringColor(percent) }, { label: 'Available', value: waiting ? 'Waiting…' : `${(100 - percent).toFixed(1)}%` }, { label: 'Logical CPUs', value: cores?.toString() ?? 'Unavailable' }]}/>;
}

export function Metric({ label, value, color }: { label: string; value: string; color?: string }) {
  return <div className="row spread nowrap"><span className="muted">{label}</span><span className="number" style={{ fontWeight: 500, color }}>{value}</span></div>;
}

function useNarrow() {
  const [narrow, setNarrow] = useState(() => window.matchMedia(NARROW_QUERY).matches);
  useEffect(() => {
    const query = window.matchMedia(NARROW_QUERY);
    const update = () => setNarrow(query.matches);
    query.addEventListener('change', update);
    return () => query.removeEventListener('change', update);
  }, []);
  return narrow;
}

export function HistoryChart({ samples, metric, seconds, now }: { samples: ResourceSample[]; metric: 'memory' | 'cpu'; seconds: number; now: number }) {
  const narrow = useNarrow(); const id = useId(); const memory = metric === 'memory';
  const values = samples.filter(sample => sample.time >= now / 1000 - seconds && sample[metric] !== undefined);
  const max = 100;
  const start = now / 1000 - seconds; const canvas = narrow ? 320 : 630; const width = canvas - 70, height = 150;
  const x = (time: number) => 48 + Math.min(1, Math.max(0, (time - start) / seconds)) * width;
  const y = (value: number) => 20 + height - value / max * height;
  let path = '';
  values.forEach((sample, index) => { path += `${index === 0 || sample.time - values[index - 1].time > 3 ? 'M' : 'L'}${x(sample.time).toFixed(2)},${y(sample[metric]!).toFixed(2)} `; });
  const title = `${memory ? 'Memory used' : 'CPU usage'} over the last ${seconds} seconds. ${values.length} measured samples.`;
  const last = values[values.length - 1];
  return <div style={{ minWidth: 0 }}>
    <svg viewBox={`0 0 ${canvas} 210`} className="chart" role="img" aria-labelledby={id} style={{ overflow: 'visible' }}>
      <title id={id}>{title}</title>
      {[0, .25, .5, .75, 1].map(tick => <g key={tick}><line className="grid-line" x1="48" x2={48 + width} y1={20 + height * tick} y2={20 + height * tick} strokeDasharray="3 5"/><text x="39" y={24 + height * tick} textAnchor="end">{`${Math.round(max * (1 - tick))}%`}</text></g>)}
      {[0, .5, 1].map(tick => <text key={tick} x={48 + width * tick} y="196" textAnchor={tick === 0 ? 'start' : tick === 1 ? 'end' : 'middle'}>{formatClock(start + seconds * tick)}</text>)}
      <path d={path} className="series-1" strokeWidth="2.5" fill="none" strokeLinejoin="round" strokeLinecap="round"/>
      {last && <circle cx={x(last.time)} cy={y(last[metric]!)} r="4" style={{ fill: 'var(--primary)' }}><title>{last[metric]!.toFixed(2)} %</title></circle>}
      {values.length < 2 && <text x={48 + width / 2} y="90" textAnchor="middle">Collecting live samples…</text>}
    </svg>
    <span className="small muted">{values.length} samples</span>
  </div>;
}
