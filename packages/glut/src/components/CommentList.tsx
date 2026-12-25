import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";

/** What several people or agents said about something, the oldest first. */
export function CommentList({ className, ...props }: ComponentProps<"ol">) {
  return <ol className={classes("g-comments", className)} {...props} />;
}

export interface CommentProps {
  author: string;
  /** Tells the user's own comments, those of others and automatic ones apart. */
  tone?: "own" | "system";
  /** When it was written, ready to read. */
  time?: string;
  /** The same for programs, for example `2026-05-04T10:00:00Z`. */
  dateTime?: string;
  /** The application has to sanitize formatted text of a model itself. */
  children: ReactNode;
}

export function Comment({ author, tone, time, dateTime, children }: CommentProps) {
  return (
    <li className={classes("g-comment", tone && `g-comment--${tone}`)}>
      <div className="g-comment__head">
        <span className="g-comment__avatar" aria-hidden>
          {[...author][0]?.toUpperCase()}
        </span>
        <strong>{author}</strong>
        {time && (
          <time className="g-comment__time" dateTime={dateTime}>
            {time}
          </time>
        )}
      </div>
      <div className="g-comment__text">{children}</div>
    </li>
  );
}
