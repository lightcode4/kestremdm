import { useRef, useState, type CSSProperties, type ReactNode } from 'react';

/* Small controls the dialogs share. Each one draws the thing it controls:
   the connection picker shows the split, the hour strip shows the day. */

/** A segmented switch whose highlight slides to the chosen option. */
export function Segmented<T extends string | number>(props: {
  value: T;
  options: { id: T; label: ReactNode; title?: string }[];
  onChange: (v: T) => void;
  label: string;
  size?: 'sm' | 'md';
  /** Tabs switch panels; a plain choice is a radio group. */
  role?: 'tablist' | 'radiogroup';
}) {
  const role = props.role ?? 'radiogroup';
  const i = Math.max(0, props.options.findIndex((o) => o.id === props.value));
  const ref = useRef<HTMLDivElement>(null);
  const move = (d: number) => {
    const n = props.options.length;
    const next = props.options[(i + d + n) % n];
    props.onChange(next.id);
    // keep focus on the chosen option, like a native radio group
    requestAnimationFrame(() => ref.current?.querySelector<HTMLButtonElement>('[data-on]')?.focus());
  };
  return (
    <div
      ref={ref}
      className="ui-seg"
      data-size={props.size ?? 'md'}
      role={role}
      aria-label={props.label}
      style={{ '--n': props.options.length, '--i': i } as CSSProperties}
      onKeyDown={(e) => {
        if (e.key === 'ArrowRight' || e.key === 'ArrowDown') {
          e.preventDefault();
          move(1);
        } else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') {
          e.preventDefault();
          move(-1);
        }
      }}
    >
      <span className="ui-seg__thumb" aria-hidden="true" />
      {props.options.map((o) => {
        const on = o.id === props.value;
        return (
          <button
            key={String(o.id)}
            type="button"
            role={role === 'tablist' ? 'tab' : 'radio'}
            aria-selected={role === 'tablist' ? on : undefined}
            aria-checked={role === 'radiogroup' ? on : undefined}
            tabIndex={on ? 0 : -1}
            data-on={on || undefined}
            title={o.title}
            onClick={() => props.onChange(o.id)}
          >
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

/** How a file will be split: one cell per connection, in the segment ribbon's language. */
export function SplitPreview({ parts, single }: { parts: number; single?: boolean }) {
  const n = single ? 1 : parts;
  return (
    <div className="ui-split" data-single={single || undefined} aria-hidden="true">
      {Array.from({ length: 32 }, (_, k) => (
        <span key={k} data-on={k < n || undefined} style={{ '--k': k } as CSSProperties} />
      ))}
    </div>
  );
}

/** A minus / value / plus control for small counts. */
export function Stepper(props: {
  value: number;
  min: number;
  max: number;
  onChange: (v: number) => void;
  label: string;
}) {
  const set = (v: number) => props.onChange(Math.min(props.max, Math.max(props.min, v)));
  return (
    <div className="ui-step" role="group" aria-label={props.label}>
      <button type="button" onClick={() => set(props.value - 1)} disabled={props.value <= props.min} aria-label={`Fewer: ${props.label}`}>
        −
      </button>
      <input
        value={props.value}
        inputMode="numeric"
        aria-label={props.label}
        onChange={(e) => {
          const v = parseInt(e.target.value, 10);
          if (Number.isFinite(v)) set(v);
        }}
        onKeyDown={(e) => {
          if (e.key === 'ArrowUp') {
            e.preventDefault();
            set(props.value + 1);
          } else if (e.key === 'ArrowDown') {
            e.preventDefault();
            set(props.value - 1);
          }
        }}
      />
      <button type="button" onClick={() => set(props.value + 1)} disabled={props.value >= props.max} aria-label={`More: ${props.label}`}>
        +
      </button>
    </div>
  );
}

const pad = (h: number) => String(h).padStart(2, '0');

/** Whether hour h falls in [start, end), wrapping past midnight like the engine does. */
export function inWindow(h: number, start: number | null, end: number | null) {
  if (start === null || end === null) return true;
  return start <= end ? h >= start && h < end : h >= start || h < end;
}

/**
 * The day as 24 cells. Drag across it to choose the active hours; the current
 * hour is marked. Selects beside it stay the keyboard way in.
 */
export function HourStrip(props: {
  start: number | null;
  end: number | null;
  onChange: (start: number | null, end: number | null) => void;
  invalid?: boolean;
}) {
  const [drag, setDrag] = useState<number | null>(null);
  const now = new Date().getHours();
  const any = props.start === null && props.end === null;
  const pick = (from: number, to: number) => {
    const end = (to + 1) % 24;
    props.onChange(from, end === from ? (from + 1) % 24 : end);
  };
  return (
    <div className="ui-hours" data-any={any || undefined} data-invalid={props.invalid || undefined}>
      <div
        className="ui-hours__cells"
        onPointerLeave={() => drag !== null && setDrag(null)}
        onPointerUp={() => setDrag(null)}
      >
        {Array.from({ length: 24 }, (_, h) => (
          <span
            key={h}
            data-on={!any && inWindow(h, props.start, props.end) ? true : undefined}
            data-now={h === now || undefined}
            title={`${pad(h)}:00–${pad((h + 1) % 24)}:00`}
            onPointerDown={(e) => {
              e.preventDefault();
              setDrag(h);
              pick(h, h);
            }}
            onPointerEnter={() => drag !== null && pick(drag, h)}
          />
        ))}
      </div>
      <div className="ui-hours__scale" aria-hidden="true">
        <span>00</span>
        <span>06</span>
        <span>12</span>
        <span>18</span>
        <span>24</span>
      </div>
    </div>
  );
}

/** An on/off switch: the knob slides, the track lights. */
export function Switch(props: { checked: boolean; onChange: (v: boolean) => void; label: string; disabled?: boolean }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={props.checked}
      aria-label={props.label}
      disabled={props.disabled}
      className="ui-switch"
      onClick={() => props.onChange(!props.checked)}
    >
      <i aria-hidden="true" />
    </button>
  );
}
