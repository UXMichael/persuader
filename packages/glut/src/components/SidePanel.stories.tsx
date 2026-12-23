import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { SidePanel } from "./SidePanel.tsx";

const meta = {
  title: "Layout/SidePanel",
  component: SidePanel,
  args: { title: "Project", collapsed: false, onToggle: () => {}, children: <p>Files in the chat appear here.</p> },
  render: function Controlled(args) {
    const [collapsed, setCollapsed] = useState(args.collapsed);
    return (
      <div style={{ display: "flex", height: 240, border: "1px solid var(--line)" }}>
        <main className="body-sm" style={{ flex: 1, padding: 16 }}>The content of the page</main>
        <SidePanel {...args} collapsed={collapsed} onToggle={() => setCollapsed(!collapsed)} />
      </div>
    );
  },
} satisfies Meta<typeof SidePanel>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Open: Story = {};
export const Collapsed: Story = { args: { collapsed: true } };
export const German: Story = {
  args: {
    title: "Projekt",
    labels: { toggle: "Seitenleiste", expand: "Seitenleiste ausklappen", collapse: "Seitenleiste einklappen" },
  },
};
