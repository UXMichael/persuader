import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";

export interface IconToggleProps extends Omit<ComponentProps<"button">, "onChange" | "children"> {
  /** What is on or off, for screen readers and as a tooltip. It stays the same in both states. */
  label: string;
  pressed: boolean;
  /** An `Icon`; it is filled while pressed. */
  icon: ReactNode;
  onChange: (pressed: boolean) => void;
}

/** Switches one thing on or off where there is no room for a text, such as a favorite in a table. */
export function IconToggle({ label, pressed, icon, onChange, className, ...props }: IconToggleProps) {
  return (
    <button
      type="button"
      className={classes("g-icon-toggle", className)}
      aria-label={label}
      aria-pressed={pressed}
      title={label}
      onClick={() => onChange(!pressed)}
      {...props}
    >
      {icon}
    </button>
  );
}
