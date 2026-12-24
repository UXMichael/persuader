import type { Meta, StoryObj } from "@storybook/react-vite";
import { Meter } from "./Meter.tsx";

const meta = {
  title: "Data/Meter",
  component: Meter,
  args: { label: "Context", value: 38_000, max: 200_000, text: "19% of 200K" },
} satisfies Meta<typeof Meter>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const Empty: Story = { args: { value: 0, text: "0% of 200K" } };
export const Warning: Story = { args: { value: 160_000, text: "80% of 200K, filling up" } };
export const Danger: Story = { args: { value: 190_000, text: "95% of 200K, almost full" } };
/** Without warnings, for a size that may be used up. */
export const Quota: Story = {
  args: { label: "Storage", value: 98, max: 100, text: "98 of 100 GB", warnAt: Infinity, dangerAt: Infinity },
};
