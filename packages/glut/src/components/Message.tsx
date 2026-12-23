import type { ComponentProps } from "react";
import { classes } from "../classes.ts";

export interface MessageProps extends ComponentProps<"article"> {
  /** Who wrote it, for screen readers. */
  "aria-label": string;
  /** Written by the user: in a frame, with its line breaks. */
  own?: boolean;
}

/**
 * A message in a conversation. The content is up to the application; it has to
 * sanitize formatted text from a model itself.
 */
export function Message({ own, className, ...props }: MessageProps) {
  return <article className={classes("g-message", own && "g-message--user", className)} {...props} />;
}
