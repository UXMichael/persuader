import { structuredPatch, type StructuredPatch } from "diff";
import { useMemo } from "react";
import type { FileDiff } from "./api";

/** Larger diffs start collapsed. */
const OPEN_LINES = 200;
/** Milliseconds to look for the smallest diff before giving up. */
const TIME_LIMIT = 500;

export interface Line {
  kind: "added" | "removed" | "context" | "note";
  text: string;
  /** Line numbers in the old and the new file. */
  old?: number;
  new?: number;
}

export interface Diff {
  hunks: Line[][];
  added: number;
  removed: number;
}

/** The changed lines with some context, or null when that takes too long. */
export function compare(file: FileDiff, timeout = TIME_LIMIT): Diff | null {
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
    return hunk.lines.map((line): Line => {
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
  const count = (kind: Line["kind"]) => hunks.flat().filter((line) => line.kind === kind).length;
  return { hunks, added: count("added"), removed: count("removed") };
}

const SIGNS = { added: "+", removed: "\u2212", context: "", note: "" };

export function DiffView({ title, file }: { title: string; file: FileDiff }) {
  const diff = useMemo(() => compare(file), [file]);
  const lines = diff?.hunks.reduce((sum, hunk) => sum + hunk.length, 0) ?? 0;
  return (
    <details className="g-disclosure g-diff" open={lines <= OPEN_LINES}>
      <summary title={file.path}>
        {title}
        {diff && (
          <>
            {" "}
            <span className="g-diff__count g-diff__count--added">+{diff.added}</span>{" "}
            <span className="g-diff__count g-diff__count--removed">−{diff.removed}</span>
          </>
        )}
        {file.oldText == null && <span className="origin"> new file</span>}
      </summary>
      {!diff && <p className="origin g-disclosure__body">Too many changes to compare.</p>}
      {diff && lines === 0 && <p className="origin g-disclosure__body">No changes in the text.</p>}
      {diff && lines > 0 && (
        <div className="g-diff__scroll" tabIndex={0} role="group" aria-label={`Changes: ${title}`}>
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
