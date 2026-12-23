import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";

/** Names with one setting each, such as tools and whether they may run. */
export function RuleList({ className, ...props }: ComponentProps<"ul">) {
  return <ul className={classes("g-rules", className)} {...props} />;
}

export interface RuleProps extends Omit<ComponentProps<"li">, "children"> {
  name: string;
  description?: ReactNode;
  /** Where the value comes from when it is not set here. */
  origin?: ReactNode;
  /** The control, usually a `Select` whose `aria-label` is the name. */
  children: ReactNode;
}

export function Rule({ name, description, origin, children, className, ...props }: RuleProps) {
  return (
    <li className={classes("g-rule", className)} {...props}>
      <div>
        <span className="g-rule__name">{name}</span>
        {origin && <span className="g-rule__origin">{origin}</span>}
        {description && <p className="g-rule__text">{description}</p>}
      </div>
      <div className="g-rule__control">{children}</div>
    </li>
  );
}
