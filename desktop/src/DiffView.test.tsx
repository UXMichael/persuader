import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, test } from "vitest";
import type { FileDiff } from "./api";
import { compare, DiffView } from "./DiffView";

afterEach(cleanup);

const file = (oldText: string | null, newText: string): FileDiff => ({
  type: "diff",
  path: "/p/a.txt",
  oldText,
  newText,
});
const numbers = (count: number) => Array.from({ length: count }, (_, i) => `line ${i + 1}\n`);

test("changed lines carry the line numbers of both files", () => {
  const before = numbers(30);
  const after = before.with(1, "changed\n").toSpliced(25, 0, "extra\n");
  const diff = compare(file(before.join(""), after.join("")))!;
  expect([diff.added, diff.removed, diff.hunks.length]).toEqual([2, 1, 2]);
  expect(diff.hunks[0]!.slice(0, 4)).toEqual([
    { kind: "context", text: "line 1", old: 1, new: 1 },
    { kind: "removed", text: "line 2", old: 2 },
    { kind: "added", text: "changed", new: 2 },
    { kind: "context", text: "line 3", old: 3, new: 3 },
  ]);
  expect(diff.hunks[1]).toContainEqual({ kind: "added", text: "extra", new: 26 });
});

test("a missing line break at the end is a note, not a line", () => {
  const diff = compare(file("a", "a\n"))!;
  expect(diff.hunks[0]!.map(({ kind }) => kind)).toEqual(["removed", "note", "added"]);
});

test("new files are marked, code is shown as text", () => {
  render(<DiffView title="Edit a.html" file={file(null, "<img src=x>\n")} />);
  expect(screen.getByText("new file")).toBeTruthy();
  expect(screen.getByText("+1")).toBeTruthy();
  expect(screen.getByText("<img src=x>").tagName).toBe("TD");
});

test("large diffs start collapsed and hopeless ones give up", () => {
  render(<DiffView title="Edit big.txt" file={file(null, numbers(500).join(""))} />);
  expect(screen.getByRole<HTMLDetailsElement>("group", { name: "" }).open).toBe(false);
  const other = numbers(20000).map((line) => `x ${line}`);
  expect(compare(file(numbers(20000).join(""), other.join("")), 1)).toBeNull();
});
