import type { Meta, StoryObj } from "@storybook/react-vite";
import { ForgeSymbol } from "./ForgeSymbol.tsx";
import { Thinking } from "./Thinking.tsx";

const meta = {
  title: "Status/Thinking",
  component: Thinking,
  argTypes: { symbol: { control: false } },
} satisfies Meta<typeof Thinking>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Ember: Story = {};
export const Forge: Story = { args: { symbol: <ForgeSymbol /> } };
export const WithExplanation: Story = {
  args: { symbol: <ForgeSymbol />, children: "Thinking. The first search may load a model." },
};
