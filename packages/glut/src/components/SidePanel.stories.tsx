import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { SidePanel } from "./SidePanel.tsx";
import { TabPanel, Tabs } from "./Tabs.tsx";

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
export const Left: Story = {
  render: (args) => (
    <div style={{ display: "flex", height: 240, border: "1px solid var(--line)" }}>
      <SidePanel {...args} side="left" />
      <main className="body-sm" style={{ flex: 1, padding: 16 }}>The content of the page</main>
    </div>
  ),
};
export const German: Story = {
  args: {
    title: "Projekt",
    labels: { toggle: "Seitenleiste", expand: "Seitenleiste ausklappen", collapse: "Seitenleiste einklappen" },
  },
};
/** Several kinds of content share the panel. */
export const WithTabs: Story = {
  render: function Tabbed(args) {
    const [collapsed, setCollapsed] = useState(false);
    const [tab, setTab] = useState("files");
    return (
      <div style={{ display: "flex", height: 240, border: "1px solid var(--line)" }}>
        <main className="body-sm" style={{ flex: 1, padding: 16 }}>The content of the page</main>
        <SidePanel
          {...args}
          collapsed={collapsed}
          onToggle={() => setCollapsed(!collapsed)}
          toolbar={
            <Tabs
              id="panel"
              label="Project"
              items={[
                { value: "files", label: "Files", count: 2 },
                { value: "chats", label: "Chats", count: 5 },
              ]}
              value={tab}
              onChange={setTab}
            />
          }
        >
          <TabPanel tabs="panel" value="files" current={tab}>Files in the chat</TabPanel>
          <TabPanel tabs="panel" value="chats" current={tab}>Earlier chats</TabPanel>
        </SidePanel>
      </div>
    );
  },
};
