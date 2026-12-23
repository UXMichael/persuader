import type { Meta, StoryObj } from "@storybook/react-vite";
import { Stat, StatGroup } from "./Stat.tsx";

const meta = {
  title: "Data/Stat",
  component: Stat,
  subcomponents: { StatGroup },
  args: { label: "Brent", value: "96.10", unit: "$", note: "Example data" },
} satisfies Meta<typeof Stat>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const Live: Story = { args: { live: true } };
export const Small: Story = { args: { small: true } };
export const Group: Story = {
  render: () => (
    <StatGroup>
      <Stat live label="Brent" value="96.10" unit="$" />
      <Stat label="WTI" value="92.40" unit="$" />
    </StatGroup>
  ),
};
