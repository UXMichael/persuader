import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";

export interface DisclosureProps extends ComponentProps<"details"> {
  summary: ReactNode;
  /** Without the padding around the content, for content that brings its own. */
  bare?: boolean;
}

/** Details that open on request. */
export function Disclosure({ summary, bare, className, children, ...props }: DisclosureProps) {
  return (
    <details className={classes("g-disclosure", className)} {...props}>
      <summary>{summary}</summary>
      {bare ? children : <div className="g-disclosure__body">{children}</div>}
    </details>
  );
}
