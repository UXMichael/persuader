import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { TabPanel, Tabs } from "./Tabs.tsx";

const meta = {
  title: "Navigation/Tabs",
  component: Tabs<string>,
  args: {
    id: "example",
    label: "Project",
    items: [
      { value: "files", label: "Files" },
      { value: "changes", label: "Changes" },
      { value: "chats", label: "Chats" },
    ],
    value: "files",
    onChange: () => {},
  },
  render: function Controlled(args) {
    const [value, setValue] = useState(args.value);
    return (
      <>
        <div style={{ borderBottom: "1px solid var(--line)" }}>
          <Tabs {...args} value={value} onChange={setValue} />
        </div>
        {args.items.map((item) => (
          <TabPanel key={item.value} tabs={args.id} value={item.value} current={value}>
            <p className="body-sm">The content of “{item.label}”</p>
          </TabPanel>
        ))}
      </>
    );
  },
} satisfies Meta<typeof Tabs<string>>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
/** The number of entries behind a tab. */
export const WithCounts: Story = {
  args: {
    items: [
      { value: "files", label: "Files", count: 3 },
      { value: "changes", label: "Changes", count: 0 },
      { value: "chats", label: "Chats", count: 12 },
    ],
  },
};
