import { Skeleton } from './kit';

// Shared loading and empty states so every page reports them the same way.
export function LoadingState({ label }: { label: string }) {
  return <div role="status" aria-label={label}>
    <p className="muted" style={{ marginBottom: 12 }}>{label}</p>
    <Skeleton/><Skeleton short/>
  </div>;
}

export function EmptyState({ title, hint }: { title: string; hint?: string }) {
  return <div style={{ padding: '64px 0', textAlign: 'center' }}>
    <h2>{title}</h2>
    {hint && <p className="muted small" style={{ marginTop: 8 }}>{hint}</p>}
  </div>;
}
