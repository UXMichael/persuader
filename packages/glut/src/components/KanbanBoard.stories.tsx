import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Badge } from "./Badge.tsx";
import { Button } from "./Button.tsx";
import { KanbanBoard, type KanbanLane } from "./KanbanBoard.tsx";

const epic = <Badge tone="brand">Epic</Badge>;
const story = <Badge tone="info">User story</Badge>;
const bug = <Badge tone="danger">Bug</Badge>;
const task = <Badge>Task</Badge>;

const lanes: KanbanLane[] = [
  {
    id: "backlog",
    title: "Backlog",
    hint: "Collect work here",
    action: <Button small variant="ghost">New</Button>,
    cards: [
      { id: "9", number: "#9", kind: story, title: "Customers can save a cart for later" },
      { id: "10", number: "#10", kind: bug, title: "Prices without decimals on the invoice", facts: ["1 comment"] },
    ],
  },
  {
    id: "ready",
    title: "Ready",
    hint: "The team starts with the first one",
    cards: [
      { id: "6", number: "#6", kind: task, title: "Write tests for the export", detail: "Part of #3" },
      { id: "4", number: "#4", kind: bug, title: "Export button does nothing in Safari" },
    ],
  },
  {
    id: "progress",
    title: "Work in Progress",
    cards: [
      {
        id: "3",
        number: "#3",
        kind: epic,
        title: "Export of all orders",
        state: { label: "Waits for its parts" },
        facts: ["1 of 3 done"],
      },
      {
        id: "5",
        number: "#5",
        kind: task,
        title: "Write the file in the background",
        detail: "Part of #3",
        state: { label: "The team works on it", tone: "info" },
        facts: ["2 comments"],
      },
      { id: "2", number: "#2", kind: story, title: "Sign in with a company account", state: { label: "Needs you", tone: "warn" } },
    ],
  },
  { id: "review", title: "Review", hint: "Check the result", cards: [{ id: "1", number: "#1", kind: task, title: "Choose the columns", facts: ["4 comments"] }] },
  { id: "done", title: "Done", cards: [] },
];

function move(lanes: readonly KanbanLane[], id: string, lane: string, before: string | null): KanbanLane[] {
  const card = lanes.flatMap(({ cards }) => cards).find((card) => card.id === id)!;
  return lanes.map((other) => {
    const cards = other.cards.filter((card) => card.id !== id);
    if (other.id !== lane) return { ...other, cards };
    const index = cards.findIndex((card) => card.id === before);
    return { ...other, cards: cards.toSpliced(index < 0 ? cards.length : index, 0, card) };
  });
}

const meta = {
  title: "Data/KanbanBoard",
  component: KanbanBoard,
  args: { label: "Shop", lanes, value: null, onChange: () => {} },
  render: function Controlled(args) {
    const [lanes, setLanes] = useState(args.lanes);
    const [value, setValue] = useState(args.value);
    return (
      <KanbanBoard
        {...args}
        lanes={lanes}
        value={value}
        onChange={setValue}
        onMove={(card, lane, before) => setLanes((current) => move(current, card, lane, before))}
      />
    );
  },
} satisfies Meta<typeof KanbanBoard>;
export default meta;
type Story = StoryObj<typeof meta>;

/** Drag a card, or focus it and press Alt with an arrow key. */
export const Default: Story = {};
export const CardOpen: Story = { args: { value: "5" } };
/** Without `onMove` the board only shows the state. */
export const ReadOnly: Story = { render: (args) => <KanbanBoard {...args} /> };
/** The lanes keep their width and the board scrolls. */
export const Narrow: Story = {
  render: (args) => (
    <div style={{ maxWidth: 520 }}>
      <KanbanBoard {...args} />
    </div>
  ),
};
