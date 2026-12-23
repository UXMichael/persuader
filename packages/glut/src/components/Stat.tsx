import type { ReactNode } from "react";
import { classes } from "../classes.ts";

export interface StatProps {
  label: ReactNode;
  /** The number, formatted for the reader. */
  value: ReactNode;
  unit?: ReactNode;
  /** What the number means: a comparison, a period, a source. */
  note?: ReactNode;
  /** The one current value of the view. */
  live?: boolean;
  small?: boolean;
}

/** A key figure with its unit. */
export function Stat({ label, value, unit, note, live, small }: StatProps) {
  return (
    <div className={classes("g-stat", live && "g-stat--live", small && "g-stat--sm")}>
      <span className="g-stat__label">{label}</span>
      <span className="g-stat__value">
        {value}
        {unit && <small>{unit}</small>}
      </span>
      {note && <span className="g-stat__sub">{note}</span>}
    </div>
  );
}

/** Key figures side by side. */
export const StatGroup = ({ children }: { children: ReactNode }) => (
  <div className="g-stats">{children}</div>
);
