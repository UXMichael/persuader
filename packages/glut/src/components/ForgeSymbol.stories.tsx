import type { Meta, StoryObj } from "@storybook/react-vite";
import { ForgeSymbol } from "./ForgeSymbol.tsx";

const meta = {
  title: "Status/ForgeSymbol",
  component: ForgeSymbol,
} satisfies Meta<typeof ForgeSymbol>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const Large: Story = { args: { size: 160 } };
