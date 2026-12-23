import type { ComponentProps } from "react";
import { classes } from "../classes.ts";

export interface BadgeProps extends ComponentProps<"span"> {
  /** Without a tone the badge is neutral. */
  tone?: "ok" | "warn" | "danger" | "info" | "brand";
  /** The value that matters right now, marked with the square of the brand. */
  live?: boolean;
}

/** A state as a word. */
export function Badge({ tone, live, className, ...props }: BadgeProps) {
  return (
    <span
      className={classes("g-badge", tone && `g-badge--${tone}`, live && "g-badge--live", className)}
      {...props}
    />
  );
}
