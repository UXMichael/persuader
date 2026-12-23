import type { Meta, StoryObj } from "@storybook/react-vite";
import { CodeBlock } from "./CodeBlock.tsx";
import { Disclosure } from "./Disclosure.tsx";

const meta = {
  title: "Layout/Disclosure",
  component: Disclosure,
  args: { summary: "Output", children: <CodeBlock>cargo build{"\n"}Finished in 12 s</CodeBlock> },
} satisfies Meta<typeof Disclosure>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Closed: Story = {};
export const Open: Story = { args: { open: true } };
