import type { ComponentProps } from "react";
import { classes } from "../classes.ts";

export interface CodeBlockProps extends ComponentProps<"pre"> {
  /** Breaks long lines instead of scrolling. */
  wrap?: boolean;
}

/** Source text or the output of a program. */
export function CodeBlock({ wrap, className, ...props }: CodeBlockProps) {
  return <pre className={classes("g-codeblock", wrap && "g-codeblock--wrap", className)} {...props} />;
}
