import type { Meta, StoryObj } from "@storybook/react-vite";
import { ErrorSummary } from "./ErrorSummary.tsx";

const item = (label: string) => ({ id: label, label });

const meta = {
  title: "Forms/ErrorSummary",
  component: ErrorSummary<string>,
  args: { items: [item("Port")], onSelect: () => {} },
} satisfies Meta<typeof ErrorSummary<string>>;
export default meta;
type Story = StoryObj<typeof meta>;

export const OneField: Story = {};
export const SeveralFields: Story = {
  args: { items: ["Port", "Address", "Name", "Interval", "Region"].map(item) },
};
