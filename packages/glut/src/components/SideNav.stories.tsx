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
