import type { ReactNode } from "react";
import { classes } from "../classes.ts";

export interface PanelProps {
  title?: ReactNode;
  subtitle?: ReactNode;
  /** Buttons or a `Segment` next to the title. */
  actions?: ReactNode;
  /** Source and date of the data. */
  footer?: ReactNode;
  /** With a smaller title, for the parts of a page that has a title itself. */
  small?: boolean;
  className?: string;
  children: ReactNode;
}

/** A block of content on the page. */
export function Panel({ title, subtitle, actions, footer, small, className, children }: PanelProps) {
  const Title = small ? "h3" : "h2";
  return (
    <section className={classes("g-panel", small && "g-panel--sm", className)}>
      {(title || actions) && (
        <div className="g-panel__head">
          <div>
            {title && <Title className="g-panel__title">{title}</Title>}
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
