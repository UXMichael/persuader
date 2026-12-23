import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Stepper } from "./Stepper.tsx";

const meta = {
  title: "Navigation/Stepper",
  component: Stepper,
  args: { steps: ["Project", "Model", "Changes", "Review"], current: 2, onSelect: () => {} },
  render: function Controlled(args) {
    const [current, setCurrent] = useState(args.current);
    return <Stepper {...args} current={current} onSelect={setCurrent} />;
  },
} satisfies Meta<typeof Stepper>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const FirstStep: Story = { args: { current: 0 } };
export const Disabled: Story = { args: { disabled: true } };
