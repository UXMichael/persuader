import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import { compare, Diff } from "./Diff.tsx";

afterEach(cleanup);

const file = (oldText: string | null, newText: string): { oldText: string | null; newText: string } => ({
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
  render(<Diff title="Edit a.html" {...file(null, "<img src=x>\n")} />);
  expect(screen.getByText("new file")).toBeTruthy();
  expect(screen.getByText("+1")).toBeTruthy();
  expect(screen.getByText("<img src=x>").tagName).toBe("TD");
});

test("large diffs start collapsed and hopeless ones give up", () => {
  render(<Diff title="Edit big.txt" {...file(null, numbers(500).join(""))} />);
  expect(screen.getByRole<HTMLDetailsElement>("group", { name: "" }).open).toBe(false);
  // In another order: texts without a common line are compared at once.
  const other = numbers(20000).reverse();
  expect(compare(file(numbers(20000).join(""), other.join("")), 1)).toBeNull();
});

test("a comment is written at its line and shown there", async () => {
  const user = userEvent.setup();
  const onComment = vi.fn();
  const onRemoveComment = vi.fn();
  const comments = [{ id: 7, line: 2, removed: true, text: "Keep this" }];
  render(
    <Diff
      title="Edit a.txt"
      {...file("a\nb\nc\n", "a\nB\nc\n")}
      comments={comments}
      onComment={onComment}
      onRemoveComment={onRemoveComment}
    />,
  );
  // Below the removed line, not below the new line 2.
  const rows = screen.getAllByRole("row").map((row) => row.textContent);
  expect(rows[rows.findIndex((row) => row!.includes("Keep this")) - 1]).toContain("b");
  await user.click(screen.getByRole("button", { name: "Remove comment" }));
  expect(onRemoveComment).toHaveBeenCalledWith(7);

  // One tab stop; the arrow keys go on.
  const first = screen.getByRole("button", { name: "Comment on line 1" });
  first.focus();
  await user.keyboard("{ArrowDown}");
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Comment on removed line 2" }));
  await user.keyboard("{ArrowDown}{Enter}");
  await user.type(screen.getByRole("textbox", { name: "Comment" }), "Why upper case?{Enter}");
  expect(onComment).toHaveBeenCalledWith({ kind: "added", text: "B", new: 2 }, "Why upper case?");
  expect(screen.queryByRole("textbox")).toBeNull();
});

test("without a handler there is nothing to comment on", () => {
  render(<Diff title="Edit a.txt" {...file("a\n", "b\n")} />);
  expect(screen.queryByRole("button")).toBeNull();
});
