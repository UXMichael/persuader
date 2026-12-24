import { useState, type KeyboardEvent } from "react";
import { classes } from "../classes.ts";

export interface Bar {
  key: string;
  /** Below the bar, as far as there is room. */
  tick: string;
  /** Names the bar in the tooltip; the tick without it. */
  label?: string;
  value: number;
  /** More about it, a line each. */
  details?: readonly string[];
}

export interface BarChartProps {
  /** What is shown, with the unit. For screen readers; write it above the chart, too. */
  label: string;
  bars: readonly Bar[];
  /** The value for the reader, in the tooltip and at the axis. */
  format: (value: number) => string;
  /** Replaces the chart when all values are 0. */
  empty?: string;
  className?: string;
}

/** Steps of 1, 2 or 5 times a power of ten that cover `max`, from 0. */
export function axisSteps(max: number, count = 4): number[] {
  if (!(max > 0)) return [0];
  const rough = max / count;
  const power = 10 ** Math.floor(Math.log10(rough));
  const step = [1, 2, 5, 10].map((factor) => factor * power).find((size) => size >= rough * 0.999)!;
  const steps = Math.ceil(max / step - 1e-9);
  // The product instead of a sum, so that rounding errors do not add up.
  return Array.from({ length: steps + 1 }, (_, index) => Number((index * step).toPrecision(12)));
}

/** Labels that fit side by side. */
const MAX_TICKS = 12;
const FEW_TICKS = 6;

/**
 * Values over time or by category, as columns from one baseline. It has one color, because it
 * shows one thing. The arrow keys move through the columns. Give the numbers in a table, too.
 */
export function BarChart({ label, bars, format, empty, className }: BarChartProps) {
  const [active, setActive] = useState<number | null>(null);
  const steps = axisSteps(Math.max(0, ...bars.map(({ value }) => value)));
  const top = steps.at(-1)!;
  if (top === 0 && empty !== undefined) return <p className="g-bars__empty">{empty}</p>;

  const every = bars.length <= MAX_TICKS ? 1 : Math.ceil(bars.length / FEW_TICKS);
  const shown = active === null ? undefined : bars[active];
  const move = (event: KeyboardEvent<HTMLDivElement>, index: number) => {
    const target = { ArrowLeft: index - 1, ArrowRight: index + 1, Home: 0, End: bars.length - 1 }[event.key];
    if (event.key === "Escape") setActive(null);
    if (target === undefined || !bars[target]) return;
    event.preventDefault();
    (event.currentTarget.parentElement!.children[target] as HTMLElement).focus();
  };
  const share = (value: number) => (top > 0 ? `${(Math.max(0, value) / top) * 100}%` : "0%");
  const position = active === null ? 0 : (active + 0.5) / bars.length;

  return (
    <div className={classes("g-chart g-bars", className)} role="group" aria-label={label}>
      <div className="g-bars__axis" aria-hidden>
        {steps.map((step) => (
          <span key={step} style={{ bottom: share(step) }}>
            {format(step)}
          </span>
        ))}
      </div>
      <div className="g-bars__plot">
        {steps.map((step) => (
          <i key={step} className="g-bars__line" style={{ bottom: share(step) }} />
        ))}
        <div className="g-bars__columns" onPointerLeave={() => setActive(null)}>
          {bars.map((bar, index) => (
            <div
              key={bar.key}
              className="g-bars__slot"
              role="img"
              aria-label={[`${bar.label ?? bar.tick}: ${format(bar.value)}`, ...(bar.details ?? [])].join(", ")}
              tabIndex={index === (active ?? bars.length - 1) ? 0 : -1}
              data-active={index === active || undefined}
              onPointerEnter={() => setActive(index)}
              onFocus={() => setActive(index)}
              onBlur={() => setActive(null)}
              onKeyDown={(event) => move(event, index)}
            >
              <span className="g-bars__bar" style={{ height: share(bar.value) }} />
            </div>
          ))}
        </div>
        {shown && (
          <div
            className="g-tooltip g-bars__tooltip"
            aria-hidden
            style={{
              left: `${position * 100}%`,
              bottom: share(shown.value),
              // Stays inside of the chart.
              transform: `translateX(${-position * 100}%)`,
            }}
          >
            <strong>{format(shown.value)}</strong> {shown.label ?? shown.tick}
            {shown.details?.map((detail) => <div key={detail}>{detail}</div>)}
          </div>
        )}
      </div>
      <div className="g-bars__ticks" aria-hidden>
        {bars.map((bar, index) => (
          // Counted from the end, so that the latest one has its label.
          <span key={bar.key}>{(bars.length - 1 - index) % every === 0 && <span>{bar.tick}</span>}</span>
        ))}
      </div>
    </div>
  );
}
