import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, expect, test, vi } from "vitest";
import {
  Approval,
  axisSteps,
  BarChart,
  BottomPanel,
  Button,
  Drawer,
  Entry,
  EntryList,
  ErrorSummary,
  Field,
  Input,
  KanbanBoard,
  SummaryCard,
  LabelsProvider,
  matchingOptions,
  Meter,
  NavBar,
  Segment,
  SideNav,
  SidePanel,
  Stepper,
  TabPanel,
  Tabs,
  TaskList,
  TeamChart,
  Thinking,
  TodoList,
  DataTable,
  IconToggle,
  StarIcon,
  Typeahead,
} from "../index.ts";

afterEach(cleanup);
const user = userEvent.setup();
const byName = (name: string) => screen.getByRole("button", { name });

test("a button submits a form only on request", () => {
  render(<Button>Go</Button>);
  expect(byName("Go").getAttribute("type")).toBe("button");
});

test("a meter says how full it is and warns near the end", () => {
  const meter = (value: number) => <Meter label="Context" value={value} max={200} text={`${value} of 200`} />;
  const { container, rerender } = render(meter(20));
  const bar = screen.getByRole("meter", { name: "Context" });
  expect(bar.getAttribute("aria-valuetext")).toBe("20 of 200");
  const tone = () => container.querySelector(".g-meter")!.className;
  expect(tone()).toBe("g-meter");
  rerender(meter(150));
  expect(tone()).toContain("g-meter--warning");
  rerender(meter(230));
  expect(tone()).toContain("g-meter--danger");
  expect(bar.getAttribute("aria-valuenow")).toBe("200");
});

test("an error replaces the hint and belongs to the control", () => {
  const field = (error?: string) => (
    <Field label="Port" hint="From 1" error={error}>
      {(control) => <Input {...control} />}
    </Field>
  );
  const { rerender } = render(field());
  const input = screen.getByLabelText("Port");
  const description = () => document.getElementById(input.getAttribute("aria-describedby")!);
  expect(description()?.textContent).toBe("From 1");
  expect(input.hasAttribute("aria-invalid")).toBe(false);
  rerender(field("No number"));
  expect(description()?.textContent).toBe("No number");
  expect(input.getAttribute("aria-invalid")).toBe("true");
});

test("segment and navigation report the chosen value", async () => {
  const choose = vi.fn();
  const items = [
    { value: 1, label: "One" },
    { value: 2, label: "Two" },
  ];
  const { unmount } = render(<Segment label="View" options={items} value={1} onChange={choose} />);
  expect(byName("One").getAttribute("aria-pressed")).toBe("true");
  await user.click(byName("Two"));
  expect(choose).toHaveBeenLastCalledWith(2);
  unmount();

  const more = [...items, { value: 3, label: "Three", href: "#three" }];
  render(<NavBar brand="App" label="Main" items={more} value={3} onChange={choose} />);
  expect(screen.getByRole("link", { name: "Three" }).getAttribute("aria-current")).toBe("page");
  await user.click(byName("One"));
  expect(choose).toHaveBeenLastCalledWith(1);
});

test("the stepper only goes back", async () => {
  const select = vi.fn();
  render(<Stepper steps={["A", "B", "C"]} current={1} onSelect={select} />);
  const [first, second, third] = screen.getAllByRole<HTMLButtonElement>("button");
  expect(second!.getAttribute("aria-current")).toBe("step");
  expect(third!.disabled).toBe(true);
  await user.click(first!);
  expect(select).toHaveBeenCalledWith(0);
});

test("a collapsed side panel keeps its content and takes other labels", async () => {
  const toggle = vi.fn();
  render(
    <SidePanel title="Projekt" collapsed onToggle={toggle} labels={{ toggle: "Seitenleiste" }}>
      <input defaultValue="kept" />
    </SidePanel>,
  );
  const button = byName("Seitenleiste");
  expect(button.getAttribute("aria-expanded")).toBe("false");
  const body = document.getElementById(button.getAttribute("aria-controls")!)!;
  expect(body.hidden).toBe(true);
  expect(body.querySelector("input")!.value).toBe("kept");
  await user.click(button);
  expect(toggle).toHaveBeenCalled();
});

test("options that start with the text come first", () => {
  const options = ["my gpt", "gpt-4", "llama"].map((label) => ({ value: label, label }));
  expect(matchingOptions(options, "gpt").map(({ label }) => label)).toEqual(["gpt-4", "my gpt"]);
});

test("the typeahead keeps the old value for unknown text", async () => {
  const change = vi.fn();
  render(
    <Typeahead
      id="t"
      options={[{ value: "a", label: "Alpha" }]}
      value="a"
      onChange={change}
      labels={{ noMatch: "Kein Treffer" }}
    />,
  );
  const input = screen.getByRole<HTMLInputElement>("combobox");
  await user.type(input, "zzz");
  expect(screen.getByText("Kein Treffer")).toBeTruthy();
  await user.tab();
  expect(input.value).toBe("Alpha");
  expect(change).not.toHaveBeenCalled();
});

test("a typeahead without a visible label has a name and shows the whole value", () => {
  render(<Typeahead quiet id="t" label="Model" options={[{ value: "a", label: "Alpha" }]} value="a" onChange={() => {}} />);
  expect(screen.getByRole("combobox", { name: "Model" }).title).toBe("Model: Alpha");
});

test("the error summary names the first fields and leads to them", async () => {
  const select = vi.fn();
  const items = ["Port", "Name", "Region"].map((label) => ({ id: label, label }));
  const { rerender } = render(<ErrorSummary items={items} max={2} onSelect={select} />);
  expect(screen.getByRole("status").textContent).toContain("3 fields need attention:");
  expect(screen.getByText("and 1 more")).toBeTruthy();
  await user.click(byName("Name"));
  expect(select).toHaveBeenCalledWith("Name");
  rerender(<ErrorSummary items={[]} onSelect={select} />);
  expect(screen.getByRole("status").textContent).toBe("");
});

test("the side navigation counts the mistakes of a section", () => {
  const items = [
    { value: "a", label: "A", errors: 2 },
    { value: "b", label: "B", errors: 0 },
  ];
  render(<SideNav items={items} value="a" onChange={() => {}} />);
  expect(screen.getAllByRole("img").map((count) => count.getAttribute("aria-label"))).toEqual(["2 errors"]);
});

test("the side navigation names the topics of its sections", () => {
  const items = [
    { value: "a", label: "A", group: "One" },
    { value: "b", label: "B", group: "One" },
    { value: "c", label: "C", group: "Two" },
  ];
  render(<SideNav items={items} value="a" onChange={() => {}} />);
  expect(screen.getByRole("list", { name: "One" }).textContent).toBe("AB");
  expect(screen.getByRole("list", { name: "Two" }).textContent).toBe("C");
});

test("tabs are changed with the arrow keys and keep hidden content", async () => {
  function Example() {
    const [tab, setTab] = useState("a");
    const items = ["a", "b", "c"].map((value) => ({ value, label: value, count: value === "a" ? 2 : 0 }));
    return (
      <>
        <Tabs id="t" label="View" items={items} value={tab} onChange={setTab} />
        {items.map(({ value }) => (
          <TabPanel key={value} tabs="t" value={value} current={tab}>
            <input defaultValue={value} />
          </TabPanel>
        ))}
      </>
    );
  }
  render(<Example />);
  const shown = () => screen.getByRole("tabpanel");
  expect(shown().getAttribute("aria-labelledby")).toBe(screen.getByRole("tab", { name: "a 2" }).id);
  await user.type(within(shown()).getByRole("textbox"), "x");
  await user.click(screen.getByRole("tab", { name: "a 2" }));
  await user.keyboard("{ArrowLeft}");
  const last = screen.getByRole("tab", { selected: true });
  expect(last.textContent).toBe("c");
  expect(document.activeElement).toBe(last);
  await user.keyboard("{Home}");
  expect(within(shown()).getByRole<HTMLInputElement>("textbox").value).toBe("ax");
});

test("a sortable header tells its order and asks for the other one", async () => {
  const sort = vi.fn();
  const columns = [
    { key: "a", header: "Name", sortable: true, cell: () => "x" },
    { key: "b", header: "State", cell: () => "y" },
  ];
  const table = (descending: boolean) => (
    <DataTable
      label="t"
      columns={columns}
      rows={[1]}
      rowKey={(row) => row}
      sorting={{ key: "a", descending }}
      onSort={sort}
    />
  );
  const { rerender } = render(table(false));
  await user.click(byName("Name"));
  expect(sort).toHaveBeenLastCalledWith({ key: "a", descending: true });
  rerender(table(true));
  expect(screen.getByRole("columnheader", { name: "Name" }).getAttribute("aria-sort")).toBe("descending");
  expect(screen.queryByRole("button", { name: "State" })).toBeNull();
});

test("an icon toggle tells its state", async () => {
  const change = vi.fn();
  render(<IconToggle label="Favorite" pressed icon={<StarIcon />} onChange={change} />);
  expect(byName("Favorite").getAttribute("aria-pressed")).toBe("true");
  await user.click(byName("Favorite"));
  expect(change).toHaveBeenCalledWith(false);
});

test("the task list groups tasks, names their state and reports the chosen one", async () => {
  const choose = vi.fn();
  const items = [
    { value: "a", label: "Fix export", detail: "task/fix", state: { label: "Working", tone: "info" as const } },
    { value: "b", label: "Docs", actions: <Button small>Close Docs</Button> },
  ];
  render(<TaskList label="Tasks" groups={[{ id: "shop", title: "shop", items }]} value="a" onChange={choose} />);
  const group = within(screen.getByRole("region", { name: "shop" }));
  expect(group.getByRole("button", { name: "Fix export Working task/fix" }).getAttribute("aria-current")).toBe("true");
  await user.click(byName("Close Docs"));
  expect(choose).not.toHaveBeenCalled();
  await user.click(byName("Docs"));
  expect(choose).toHaveBeenCalledWith("b");
});

test("a question is not answered before its buttons are armed, and takes no focus", async () => {
  const onDecide = vi.fn();
  const actions = [{ id: "yes", label: "Allow" }];
  render(<Approval label="Question" title="Go?" actions={actions} onDecide={onDecide} delay={50} />);
  const allow = screen.getByRole<HTMLButtonElement>("button", { name: "Allow" });
  expect(allow.disabled).toBe(true);
  expect(document.activeElement).toBe(document.body);
  await user.click(allow);
  expect(onDecide).not.toHaveBeenCalled();
  await vi.waitFor(() => expect(allow.disabled).toBe(false));
  await user.click(allow);
  expect(onDecide).toHaveBeenCalledWith("yes");
});

test("the axis of a chart has round steps", () => {
  expect(axisSteps(2.86)).toEqual([0, 1, 2, 3]);
  expect(axisSteps(0.3)).toEqual([0, 0.1, 0.2, 0.3]);
  expect(axisSteps(170_000)).toEqual([0, 50_000, 100_000, 150_000, 200_000]);
  expect(axisSteps(0)).toEqual([0]);
});

test("a chart tells its values with the pointer and the keyboard", async () => {
  const bars = [1, 4, 2].map((value, index) => ({
    key: String(index),
    tick: `D${index}`,
    label: `Day ${index}`,
    value,
    details: [`${value * 10} requests`],
  }));
  const { container, rerender } = render(<BarChart label="Costs" bars={bars} format={(value) => `$${value}`} />);
  const slots = screen.getAllByRole("img");
  expect(slots[1]!.getAttribute("aria-label")).toBe("Day 1: $4, 40 requests");
  await user.tab();
  expect(document.activeElement).toBe(slots[2]);
  await user.keyboard("{ArrowLeft}");
  expect(container.querySelector(".g-tooltip")!.textContent).toContain("$4 Day 1");
  const none = bars.map((bar) => ({ ...bar, value: 0 }));
  rerender(<BarChart label="Costs" bars={none} format={String} empty="Nothing yet." />);
  expect(screen.getByText("Nothing yet.")).toBeTruthy();
});

test("steps say their state in words, not only in color", () => {
  render(
    <TodoList
      title="Steps"
      items={[
        { text: "Read", status: "done" },
        { text: "Write", status: "active" },
      ]}
    />,
  );
  expect(screen.getByText("1 of 2 done")).toBeTruthy();
  const steps = screen.getAllByRole("listitem");
  expect(steps[0]!.textContent).toBe("Done: Read");
  expect(steps[1]!.getAttribute("aria-current")).toBe("step");
});

test("the edge of a panel moves with the arrow keys, within limits", async () => {
  render(
    <BottomPanel title="Log" defaultHeight={200} minHeight={190}>
      text
    </BottomPanel>,
  );
  const edge = screen.getByRole("separator", { name: "Height" });
  edge.focus();
  await user.keyboard("{ArrowUp}");
  expect(edge.getAttribute("aria-valuenow")).toBe("224");
  await user.keyboard("{ArrowDown}{ArrowDown}");
  expect(edge.getAttribute("aria-valuenow")).toBe("190");
});

test("an entry is named by its title", () => {
  render(
    <EntryList aria-label="Printers">
      <Entry title="Office" meta="2" description="Second floor" actions={<Button small>Add</Button>} />
    </EntryList>,
  );
  const entry = within(screen.getByRole("listitem", { name: "Office" }));
  expect(entry.getByRole("button", { name: "Add" })).toBeTruthy();
});

test("a provider translates the texts of components, their own property wins", () => {
  const items = [{ id: "a", label: "A" }];
  render(
    <LabelsProvider
      value={{ thinking: { thinking: "Denkt nach" }, errorSummary: { title: (count) => `${count} Feld prüfen:` } }}
    >
      <Thinking />
      <ErrorSummary items={items} onSelect={() => {}} />
      <ErrorSummary items={items} onSelect={() => {}} labels={{ title: () => "Eigener Text" }} />
      <TodoList title="Schritte" items={[{ text: "Lesen", status: "done" }]} />
    </LabelsProvider>,
  );
  screen.getByText("Denkt nach");
  screen.getByText("1 Feld prüfen:");
  screen.getByText("Eigener Text");
  // What the provider leaves out stays English.
  screen.getByText("1 of 1 done");
});

test("the whole card of an agent chooses it, and problems are said in words", async () => {
  const onChange = vi.fn();
  render(
    <TeamChart
      label="Team"
      lead={{ id: "1", name: "boss" }}
      members={[
        {
          id: "2",
          name: "dba",
          facts: [{ label: "Tools", tags: [{ label: "db", count: 0 }, { label: "sonar", problem: "not connected" }] }],
        },
      ]}
      value="1"
      onChange={onChange}
    />,
  );
  const [lead, member] = screen.getAllByRole("button");
  expect(lead!.getAttribute("aria-pressed")).toBe("true");
  await userEvent.click(member!);
  expect(onChange).toHaveBeenCalledWith("2");
  // The members are a list inside of the lead's entry.
  expect(lead!.closest("li")!.contains(member!)).toBe(true);
  expect(screen.getByText("db").parentElement!.textContent).toBe("db 0");
  expect(screen.getByText("sonar").parentElement!.textContent).toBe("sonar not connected");
});

test("cards of a board move with the keyboard and by dragging", async () => {
  const onChange = vi.fn();
  const onMove = vi.fn();
  const lanes = [
    { id: "todo", title: "To do", cards: [{ id: "1", title: "First" }, { id: "2", title: "Second" }, { id: "3", title: "Third" }] },
    { id: "done", title: "Done", cards: [] },
  ];
  render(<KanbanBoard label="Work" lanes={lanes} value={null} onChange={onChange} onMove={onMove} />);
  await user.click(byName("First"));
  expect(onChange).toHaveBeenCalledWith("1");
  await user.keyboard("{ArrowRight}{Alt>}{ArrowRight}{ArrowDown}{ArrowUp}{ArrowLeft}{/Alt}");
  expect(onMove.mock.calls).toEqual([
    ["1", "done", null],
    ["1", "todo", "3"],
  ]);
  screen.getByText("First is now in To do.");

  onMove.mockClear();
  const dataTransfer = { setData: () => {} };
  const done = screen.getByRole("region", { name: "Done" });
  fireEvent.drop(done, { dataTransfer });
  expect(onMove).not.toHaveBeenCalled();
  fireEvent.dragStart(byName("Second").closest("li")!, { dataTransfer });
  fireEvent.dragOver(done, { dataTransfer });
  fireEvent.drop(done, { dataTransfer });
  expect(onMove).toHaveBeenCalledWith("2", "done", null);
});

test("a drawer takes the focus, closes with Escape and gives the focus back", async () => {
  function Page() {
    const [open, setOpen] = useState(false);
    return (
      <>
        <Button onClick={() => setOpen(true)}>Details</Button>
        {open && (
          <Drawer title="Item" onClose={() => setOpen(false)}>
            Text
          </Drawer>
        )}
      </>
    );
  }
  render(<Page />);
  await user.click(byName("Details"));
  expect(document.activeElement).toBe(screen.getByRole("dialog", { name: "Item" }));
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(document.activeElement).toBe(byName("Details"));
});

test("a drawer leaves the focus to a field that wants it", () => {
  render(
    <Drawer title="New item" onClose={() => {}}>
      <Input autoFocus aria-label="Title" />
    </Drawer>,
  );
  expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "Title" }));
});

test("a summary card opens with a click and names its figures", async () => {
  const onOpen = vi.fn();
  render(<SummaryCard title="Shop" detail="Team web" figures={[{ label: "Ready", value: 3 }]} onOpen={onOpen} />);
  await user.click(byName("Shop"));
  expect(onOpen).toHaveBeenCalledTimes(1);
  expect(screen.getByText("Ready").nextElementSibling!.textContent).toBe("3");
});
