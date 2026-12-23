import type { ReactNode } from "react";
import { classes } from "../classes.ts";

export interface PanelProps {
  title?: ReactNode;
  subtitle?: ReactNode;
  /** Buttons or a `Segment` next to the title. */
  actions?: ReactNode;
  /** Source and date of the data. */
  footer?: ReactNode;
  className?: string;
  children: ReactNode;
}

/** A block of content on the page. */
export function Panel({ title, subtitle, actions, footer, className, children }: PanelProps) {
  return (
    <section className={classes("g-panel", className)}>
      {(title || actions) && (
        <div className="g-panel__head">
          <div>
            {title && <h2 className="g-panel__title">{title}</h2>}
            {subtitle && <p className="g-panel__sub">{subtitle}</p>}
          </div>
          {actions}
        </div>
      )}
      {children}
      {footer && <div className="g-panel__foot">{footer}</div>}
    </section>
  );
}
