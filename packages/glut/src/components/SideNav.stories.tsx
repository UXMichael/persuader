import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { SideNav } from "./Navigation.tsx";

const meta = {
  title: "Navigation/SideNav",
  component: SideNav<string>,
  args: {
    items: ["Model", "Changes", "Context", "Other"].map((label) => ({ value: label, label })),
    value: "Model",
    onChange: () => {},
  },
  render: function Controlled(args) {
    const [value, setValue] = useState(args.value);
    return (
      <nav aria-label="Settings" style={{ width: 232 }}>
        <SideNav {...args} value={value} onChange={setValue} />
      </nav>
    );
  },
} satisfies Meta<typeof SideNav<string>>;
export default meta;

export const Default: StoryObj<typeof meta> = {};
/** Sections with mistakes show how many there are. */
export const WithErrors: StoryObj<typeof meta> = {
  args: {
    items: [
      { value: "Model", label: "Model" },
      { value: "Changes", label: "Changes", errors: 2 },
      { value: "Context", label: "Context" },
    ],
  },
};
/** With many sections, headings order them by topic. */
export const Grouped: StoryObj<typeof meta> = {
  args: {
    items: [
      { value: "Model", label: "Model", group: "Models" },
      { value: "Requests", label: "Requests", group: "Models" },
      { value: "Git", label: "Git", group: "Project" },
      { value: "Approvals", label: "Approvals", group: "Project", errors: 1 },
    ],
  },
};
