import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Button } from "./Button.tsx";
import { NavBar } from "./Navigation.tsx";

const meta = {
  title: "Navigation/NavBar",
  component: NavBar<string>,
  args: {
    brand: "persuader",
    label: "Main",
    items: [
      { value: "chat", label: "Chat" },
      { value: "knowledge", label: "Knowledge" },
      { value: "settings", label: "Settings" },
    ],
    value: "chat",
  },
  render: function Controlled(args) {
    const [value, setValue] = useState(args.value);
    return <NavBar {...args} value={value} onChange={setValue} />;
  },
} satisfies Meta<typeof NavBar<string>>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const Links: Story = {
  args: {
    items: [
      { value: "prices", label: "Prices", href: "#prices" },
      { value: "imports", label: "Imports", href: "#imports" },
    ],
    value: "prices",
  },
};
export const WithActions: Story = { args: { children: <Button small>Open project</Button> } };
