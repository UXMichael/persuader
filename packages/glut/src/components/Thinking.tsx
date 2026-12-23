import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";

export interface ThinkingProps extends ComponentProps<"p"> {
  /** The moving picture in front of the text, such as `ForgeSymbol`. Default: the pulsing square of Glut. */
  symbol?: ReactNode;
}

/** Shows that a model or a program is at work and nobody knows for how long. */
export function Thinking({ symbol, className, children = "Thinking", ...props }: ThinkingProps) {
  return (
    <p className={classes("g-thinking", className)} {...props}>
      {symbol ?? <span className="g-thinking__ember" aria-hidden="true" />}
      <span>{children}</span>
    </p>
  );
}
