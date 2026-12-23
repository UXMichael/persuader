import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Segment } from "./Segment.tsx";

const meta = {
  title: "Navigation/Segment",
  component: Segment<string>,
  args: {
    label: "Period",
    options: [
      { value: "day", label: "Day" },
      { value: "month", label: "Month" },
      { value: "year", label: "Year" },
    ],
    value: "month",
    onChange: () => {},
  },
  render: function Controlled(args) {
    const [value, setValue] = useState(args.value);
    return <Segment {...args} value={value} onChange={setValue} />;
  },
} satisfies Meta<typeof Segment<string>>;
export default meta;

type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const Small: Story = { args: { small: true } };
