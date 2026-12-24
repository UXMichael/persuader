import { structuredPatch, type StructuredPatch } from "diff";
import { Fragment, useMemo, useState, type KeyboardEvent } from "react";
import { classes } from "../classes.ts";
import { useLabels } from "../labels.ts";
import { Button } from "./Button.tsx";
import { Textarea } from "./Field.tsx";
import { Icon } from "./Icon.tsx";

/** Larger diffs start collapsed. */
const OPEN_LINES = 200;
/** Milliseconds to look for the smallest diff before giving up. */
const TIME_LIMIT = 500;

/** A line of a comparison. */
export interface DiffLine {
  kind: "added" | "removed" | "context" | "note";
  text: string;
  /** Line numbers in the old and the new file. */
  old?: number;
  new?: number;
}

export interface Comparison {
  hunks: DiffLine[][];
  added: number;
  removed: number;
}

export interface FileVersions {
  /** Missing for a new file. */
  oldText?: string | null;
  newText: string;
}

/** The changed lines with some context, or null when that takes too long. */
export function compare(file: FileVersions, timeout = TIME_LIMIT): Comparison | null {
  const patch: StructuredPatch | undefined = structuredPatch(
    "",
    "",
    file.oldText ?? "",
    file.newText,
    undefined,
    undefined,
    { context: 3, timeout },
  );
  if (!patch) return null;
  const hunks = patch.hunks.map((hunk) => {
    let before = hunk.oldStart;
    let after = hunk.newStart;
    return hunk.lines.map((line): DiffLine => {
      const text = line.slice(1);
      switch (line[0]) {
        case "+":
          return { kind: "added", text, new: after++ };
        case "-":
          return { kind: "removed", text, old: before++ };
        case " ":
          return { kind: "context", text, old: before++, new: after++ };
        default:
          // "\\ No newline at end of file"
          return { kind: "note", text: text.trim() };
      }
    });
  });
  const count = (kind: DiffLine["kind"]) => hunks.flat().filter((line) => line.kind === kind).length;
  return { hunks, added: count("added"), removed: count("removed") };
}

const SIGNS = { added: "+", removed: "\u2212", context: "", note: "" };

/** What someone wrote about a line. */
export interface DiffComment {
  id: string | number;
  /** The number of the line in the new file, for a removed one in the old. */
  line: number;
  removed: boolean;
  text: string;
}

export interface DiffLabels {
  newFile: string;
  tooLarge: string;
  unchanged: string;
  /** Names the table for screen readers. */
  changes: (title: string) => string;
  /** The button at a line. */
  comment: (line: number, removed: boolean) => string;
  commentText: string;
  addComment: string;
  cancelComment: string;
  removeComment: string;
}

const LABELS: DiffLabels = {
  newFile: "new file",
  tooLarge: "Too many changes to compare.",
  unchanged: "No changes in the text.",
  changes: (title) => `Changes: ${title}`,
  comment: (line, removed) => `Comment on ${removed ? "removed line" : "line"} ${line}`,
  commentText: "Comment",
  addComment: "Add comment",
  cancelComment: "Cancel",
  removeComment: "Remove comment",
};

export interface DiffProps extends FileVersions {
  /** What was done, or the name of the file. */
  title: string;
  /** The full path, as a tooltip. */
  path?: string;
  className?: string;
  labels?: Partial<DiffLabels>;
  /** Shown below their lines. */
  comments?: readonly DiffComment[];
  /** Lets the reader comment on lines. The application keeps the comments. */
  onComment?: (line: DiffLine, text: string) => void;
  onRemoveComment?: (id: DiffComment["id"]) => void;
}

const isAt = (line: DiffLine, comment: DiffComment) =>
  comment.removed ? line.kind === "removed" && line.old === comment.line : line.new === comment.line;

function CommentForm(props: { labels: DiffLabels; onAdd: (text: string) => void; onCancel: () => void }) {
  const { labels, onAdd, onCancel } = props;
  const [text, setText] = useState("");
  const add = () => text.trim() !== "" && onAdd(text.trim());
  return (
    <div className="g-diff__form">
      <Textarea
        aria-label={labels.commentText}
        autoFocus
        rows={2}
        value={text}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Escape") onCancel();
          if (event.key !== "Enter" || event.shiftKey || event.nativeEvent.isComposing) return;
          event.preventDefault();
          add();
        }}
      />
      <div className="g-diff__actions">
        <Button small variant="primary" disabled={text.trim() === ""} onClick={add}>
          {labels.addComment}
        </Button>
        <Button small variant="ghost" onClick={onCancel}>
          {labels.cancelComment}
        </Button>
      </div>
    </div>
  );
}

/** The arrow keys move between the lines, so that a diff is one stop of the tab key. */
function moveToLine(event: KeyboardEvent<HTMLElement>) {
  const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
  const button = event.target;
  if (step === undefined || !(button instanceof HTMLButtonElement)) return;
  if (!button.classList.contains("g-diff__comment")) return;
  const all = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(".g-diff__comment")];
  event.preventDefault();
  all[all.indexOf(button) + step]?.focus();
}

/** The changes to a text file. Large ones start collapsed. The reader can comment on lines. */
export function Diff(props: DiffProps) {
  const { title, path, oldText, newText, className, labels } = props;
  const { comments = [], onComment, onRemoveComment } = props;
  /** The line a comment is written for, as `hunk-line`. */
  const [writing, setWriting] = useState<string | null>(null);
  /** The line that the tab key reaches. */
  const [stop, setStop] = useState("0-0");
  const text = useLabels("diff", LABELS, labels);
  const diff = useMemo(() => compare({ oldText, newText }), [oldText, newText]);
  const lines = diff?.hunks.reduce((sum, hunk) => sum + hunk.length, 0) ?? 0;
  return (
    <details className={classes("g-disclosure g-diff", className)} open={lines <= OPEN_LINES}>
      <summary title={path}>
        {title}
        {diff && (
          <>
            {" "}
            {diff.added > 0 && <span className="g-diff__count g-diff__count--added">+{diff.added}</span>}{" "}
            {diff.removed > 0 && (
              <span className="g-diff__count g-diff__count--removed">−{diff.removed}</span>
            )}
          </>
        )}
        {oldText == null && <span className="g-diff__note"> {text.newFile}</span>}
      </summary>
      {!diff && <p className="g-diff__note g-disclosure__body">{text.tooLarge}</p>}
      {diff && lines === 0 && <p className="g-diff__note g-disclosure__body">{text.unchanged}</p>}
      {diff && lines > 0 && (
        <div className="g-diff__scroll" tabIndex={0} role="group" aria-label={text.changes(title)}>
          <table onKeyDown={moveToLine}>
            {diff.hunks.map((hunk, index) => (
              <tbody key={index}>
                {hunk.map((line, position) => {
                  const key = `${index}-${position}`;
                  const number = line.new ?? line.old;
                  const own = comments.filter((comment) => isAt(line, comment));
                  return (
                    <Fragment key={position}>
                      <tr className={line.kind}>
                        <td className="number">{line.old}</td>
                        <td className="number">
                          {line.new}
                          {onComment && number !== undefined && (
                            <button
                              type="button"
                              className="g-diff__comment"
                              aria-label={text.comment(number, line.kind === "removed")}
                              tabIndex={key === stop ? 0 : -1}
                              onFocus={() => setStop(key)}
                              onClick={() => setWriting(key)}
                            >
                              <Icon strokeWidth={2}>
                                <path d="M10 5.5v9M5.5 10h9" />
                              </Icon>
                            </button>
                          )}
                        </td>
                        <td className="sign">{SIGNS[line.kind]}</td>
                        <td className="code">{line.text}</td>
                      </tr>
                      {own.map((comment) => (
                        <tr key={comment.id} className="comment">
                          <td colSpan={4}>
                            <div className="g-diff__remark">
                              <p>{comment.text}</p>
                              {onRemoveComment && (
                                <Button small variant="ghost" onClick={() => onRemoveComment(comment.id)}>
                                  {text.removeComment}
                                </Button>
                              )}
                            </div>
                          </td>
                        </tr>
                      ))}
                      {onComment && writing === key && (
                        <tr className="comment">
                          <td colSpan={4}>
                            <CommentForm
                              labels={text}
                              onAdd={(written) => {
                                onComment(line, written);
                                setWriting(null);
                              }}
                              onCancel={() => setWriting(null)}
                            />
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })}
              </tbody>
            ))}
          </table>
        </div>
      )}
    </details>
  );
}
