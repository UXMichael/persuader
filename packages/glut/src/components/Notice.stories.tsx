import type { Meta, StoryObj } from "@storybook/react-vite";
import { Notice } from "./Notice.tsx";

const meta = {
  title: "Status/Notice",
  component: Notice,
  args: { kind: "info", title: "The data is from yesterday", children: "The source publishes at 2 pm." },
} satisfies Meta<typeof Notice>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Info: Story = {};
export const Ok: Story = {
  args: { kind: "ok", title: "Import finished", children: "264,614 rows were added." },
};
export const Warning: Story = {
  args: { kind: "warn", title: "Two rows were skipped", children: "Check the dates in lines 12 and 80." },
};
export const Danger: Story = {
  args: { kind: "danger", title: "Could not read the config", children: "Line 3 is not valid JSON." },
};
