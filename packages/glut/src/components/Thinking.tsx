import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";
import { useLabels } from "../labels.ts";

export interface ThinkingProps extends ComponentProps<"p"> {
  /** The moving picture in front of the text, such as `ForgeSymbol`. Default: the pulsing square of Glut. */
  symbol?: ReactNode;
}

export interface ThinkingLabels {
  thinking: string;
}

const LABELS: ThinkingLabels = { thinking: "Thinking" };

/** Shows that a model or a program is at work and nobody knows for how long. */
export function Thinking({ symbol, className, children, ...props }: ThinkingProps) {
  const labels = useLabels("thinking", LABELS);
  return (
    <p className={classes("g-thinking", className)} {...props}>
      {symbol ?? <span className="g-thinking__ember" aria-hidden="true" />}
      <span>{children ?? labels.thinking}</span>
    </p>
  );
}
