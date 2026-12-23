// Comments on lines of the agent's changes. They are collected and go to the agent
// with the next message; the Rust side words them (src-tauri/src/review.rs).
import { Button, Diff, FileName, type DiffComment } from "@uxmichael/glut";
import { createContext, useCallback, useContext, useMemo, useState } from "react";
import type { FileDiff, ReviewComment } from "./api";
import { visible } from "./chat";

interface Draft extends ReviewComment {
  id: number;
  /** The change it was written at: a later one of the same file has other lines. */
  diff: FileDiff;
}

let written = 0;

/** The comments of a task that were not sent yet. */
export function useReview() {
  const [drafts, setDrafts] = useState<Draft[]>([]);
  const add = useCallback(
    (diff: FileDiff, comment: Omit<ReviewComment, "path">) =>
      setDrafts((current) => [...current, { ...comment, path: diff.path, id: ++written, diff }]),
    [],
  );
  const remove = useCallback(
    (id: DiffComment["id"]) => setDrafts((current) => current.filter((draft) => draft.id !== id)),
    [],
  );
  const clear = useCallback(() => setDrafts([]), []);
  return useMemo(() => ({ drafts, add, remove, clear }), [drafts, add, remove, clear]);
}

export type Review = ReturnType<typeof useReview>;

/** A context, so that a comment does not render the whole conversation again. */
export const ReviewContext = createContext<Review | null>(null);

/** A change in the conversation, with the comments on it. */
export function ReviewedDiff({ title, diff }: { title: string; diff: FileDiff }) {
  const review = useContext(ReviewContext);
  const { path, oldText, newText } = diff;
  return (
    <Diff
      title={title}
      path={path}
      oldText={oldText}
      newText={newText}
      comments={review?.drafts.filter((draft) => draft.diff === diff)}
      onComment={
        review
          ? (line, text) =>
              review.add(diff, {
                line: (line.new ?? line.old)!,
                removed: line.kind === "removed",
                code: line.text,
                text,
              })
          : undefined
      }
      onRemoveComment={review?.remove}
    />
  );
}

/** What goes with the next message, above the message field. */
export function ReviewSummary({ review }: { review: Review }) {
  const { drafts, remove } = review;
  if (drafts.length === 0) return null;
  return (
    <section className="review" aria-label="Comments on changes">
      <p className="origin">
        {drafts.length === 1 ? "1 comment goes" : `${drafts.length} comments go`} with your next message.
      </p>
      <ul>
        {drafts.map(({ id, path, line, removed, text }) => {
          const place = `${visible(path.split(/[\\/]/).at(-1)!)}, ${removed ? "removed line" : "line"} ${line}`;
          return (
            <li key={id} className="row">
              <FileName name={text} detail={place} />
              <Button small variant="ghost" aria-label={`Remove comment on ${place}`} onClick={() => remove(id)}>
                Remove
              </Button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
