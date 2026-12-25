import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";

/** Cards side by side, as many as fit. */
export function SummaryGrid({ className, ...props }: ComponentProps<"ul">) {
  return <ul className={classes("g-summaries", className)} {...props} />;
}

export interface SummaryCardProps {
  title: string;
  /** The state as a `Badge`. */
  badge?: ReactNode;
  /** One line below the title. */
  detail?: ReactNode;
  /** Few numbers that say how far it is. */
  figures?: { label: string; value: number | string }[];
  /** Opens what the card stands for. The whole card reacts to the click. */
  onOpen: () => void;
}

/** Something with a page of its own, in short: a board, a report, a machine. */
export function SummaryCard({ title, badge, detail, figures = [], onOpen }: SummaryCardProps) {
  return (
    <li className="g-summary">
      <div className="g-summary__head">
        <button type="button" className="g-summary__title" onClick={onOpen}>
          {title}
        </button>
        {badge}
      </div>
      {detail && <span className="g-summary__detail">{detail}</span>}
      {figures.length > 0 && (
        <dl className="g-summary__figures">
          {figures.map(({ label, value }) => (
            <div key={label}>
              <dt>{label}</dt>
              <dd>{value}</dd>
            </div>
          ))}
        </dl>
      )}
    </li>
  );
}
