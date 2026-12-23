import type { Meta, StoryObj } from "@storybook/react-vite";
import { CodeBlock } from "./CodeBlock.tsx";

const meta = {
  title: "Tools/CodeBlock",
  component: CodeBlock,
  // A block that scrolls has to be reachable with the keyboard.
  args: { tabIndex: 0, children: "fn main() {\n    println!(\"a line that is longer than the narrow column it is shown in\");\n}" },
  decorators: [
    (Story) => (
      <div style={{ maxWidth: 400 }}>
        <Story />
      </div>
    ),
  ],
} satisfies Meta<typeof CodeBlock>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Scrolling: Story = {};
export const Wrapped: Story = { args: { wrap: true } };
