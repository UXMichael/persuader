import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { StarIcon } from "./Icon.tsx";
import { IconToggle } from "./IconToggle.tsx";

const meta = {
  title: "Actions/IconToggle",
  component: IconToggle,
  args: { label: "Favorite", pressed: false, icon: <StarIcon />, onChange: () => {} },
  render: function Controlled(args) {
    const [pressed, setPressed] = useState(args.pressed);
    return <IconToggle {...args} pressed={pressed} onChange={setPressed} />;
  },
} satisfies Meta<typeof IconToggle>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Off: Story = {};
export const On: Story = { args: { pressed: true } };
export const Disabled: Story = { args: { disabled: true } };
