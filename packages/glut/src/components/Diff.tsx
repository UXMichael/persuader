import { structuredPatch, type StructuredPatch } from "diff";
import { useMemo } from "react";
import { classes } from "../classes.ts";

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

export interface DiffLabels {
  newFile: string;
  tooLarge: string;
  unchanged: string;
  /** Names the table for screen readers. */
  changes: (title: string) => string;
}

const LABELS: DiffLabels = {
  newFile: "new file",
  tooLarge: "Too many changes to compare.",
  unchanged: "No changes in the text.",
  changes: (title) => `Changes: ${title}`,
};

export interface DiffProps extends FileVersions {
  /** What was done, or the name of the file. */
  title: string;
  /** The full path, as a tooltip. */
  path?: string;
  className?: string;
  labels?: Partial<DiffLabels>;
}

/** The changes to a text file. Large ones start collapsed. */
export function Diff({ title, path, oldText, newText, className, labels }: DiffProps) {
  const text = { ...LABELS, ...labels };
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
          <table>
            {diff.hunks.map((hunk, index) => (
              <tbody key={index}>
                {hunk.map((line, position) => (
                  <tr key={position} className={line.kind}>
                    <td className="number">{line.old}</td>
                    <td className="number">{line.new}</td>
                    <td className="sign">{SIGNS[line.kind]}</td>
                    <td className="code">{line.text}</td>
                  </tr>
                ))}
              </tbody>
            ))}
          </table>
        </div>
      )}
    </details>
  );
}
