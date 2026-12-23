import type { ComponentProps } from "react";
import { classes } from "../classes.ts";

export interface ButtonProps extends ComponentProps<"button"> {
  /** At most one primary button per area. */
  variant?: "primary" | "secondary" | "ghost" | "danger";
  /** For toolbars and lists. */
  small?: boolean;
}

/** Starts an action. It submits a form only with `type="submit"`. */
export function Button({ variant = "secondary", small, className, ...props }: ButtonProps) {
  return (
    <button
      type="button"
      className={classes("g-btn", `g-btn--${variant}`, small && "g-btn--sm", className)}
      {...props}
    />
  );
}
