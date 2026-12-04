import { useMode, type Mode } from './theme';

const OPTIONS: { mode: Mode; label: string }[] = [
  { mode: 'system', label: 'System' },
  { mode: 'light', label: 'Light' },
  { mode: 'dark', label: 'Dark' },
];

// A segmented control so the current theme is always visible.
export function ThemeToggle() {
  const [mode, setMode] = useMode();
  return <div role="group" aria-label="Theme" className="segmented theme-toggle">
    {OPTIONS.map(option => <button key={option.mode} type="button" aria-pressed={option.mode === mode} onClick={() => setMode(option.mode)}>{option.label}</button>)}
  </div>;
}
