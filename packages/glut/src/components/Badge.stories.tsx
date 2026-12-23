import type { Meta, StoryObj } from "@storybook/react-vite";
import { Badge } from "./Badge.tsx";

const meta = {
  title: "Status/Badge",
  component: Badge,
  args: { children: "stopped" },
} satisfies Meta<typeof Badge>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Neutral: Story = {};
export const Ok: Story = { args: { tone: "ok", children: "running" } };
export const Warning: Story = { args: { tone: "warn", children: "not set up" } };
export const Danger: Story = { args: { tone: "danger", children: "failed" } };
export const Info: Story = { args: { tone: "info", children: "starting" } };
export const Live: Story = { args: { tone: "brand", live: true, children: "live" } };
