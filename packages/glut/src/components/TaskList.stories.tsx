import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Button } from "./Button.tsx";
import { TrashIcon } from "./Icon.tsx";
import { SidePanel } from "./SidePanel.tsx";
import { TaskList, type TaskListGroup } from "./TaskList.tsx";

const groups: TaskListGroup[] = [
  {
    id: "shop",
    title: "shop",
    detail: "/home/kim/projects/shop",
    actions: (
      <Button small variant="ghost">
        New task
      </Button>
    ),
    items: [
      { value: "1", label: "Explain the checkout", state: { label: "Ready", tone: "ok" } },
      {
        value: "2",
        label: "Fix the Safari export",
        detail: "task/fix-the-safari-export",
        state: { label: "Working", tone: "info" },
      },
      {
        value: "3",
        label: "Update all dependencies to their latest versions",
        detail: "task/update-all-dependencies",
        state: { label: "Needs a decision", tone: "warn" },
      },
    ],
  },
  {
    id: "website",
    title: "website",
    detail: "/home/kim/projects/website",
    items: [{ value: "4", label: "New chat", state: { label: "Stopped" } }],
  },
];

const meta = {
  title: "Navigation/TaskList",
  component: TaskList,
  args: { label: "Tasks", groups, value: "2", onChange: () => {} },
  render: function Controlled(args) {
    const [value, setValue] = useState(args.value);
    return (
      <div style={{ maxWidth: 264 }}>
        <TaskList {...args} value={value} onChange={setValue} />
      </div>
    );
  },
} satisfies Meta<typeof TaskList>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const WithActions: Story = {
  args: {
    groups: groups.map((group) => ({
      ...group,
      items: group.items.map((item) => ({
        ...item,
        actions: (
          <Button small variant="ghost" aria-label={`Delete ${item.label}`}>
            <TrashIcon />
          </Button>
        ),
      })),
    })),
  },
};
/** At the left edge of the window, where it collapses. */
export const InSidePanel: Story = {
  render: function Panel(args) {
    const [value, setValue] = useState(args.value);
    const [collapsed, setCollapsed] = useState(false);
    return (
      <div style={{ display: "flex", height: 360, border: "1px solid var(--line)" }}>
        <SidePanel side="left" title="Tasks" collapsed={collapsed} onToggle={() => setCollapsed(!collapsed)}>
          <TaskList {...args} value={value} onChange={setValue} />
        </SidePanel>
        <main className="body-sm" style={{ flex: 1, padding: 16 }}>The task in front</main>
      </div>
    );
  },
};
