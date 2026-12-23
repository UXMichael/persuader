import type { Meta, StoryObj } from "@storybook/react-vite";
import { BottomPanel } from "./BottomPanel.tsx";
import { Button } from "./Button.tsx";
import { CodeBlock } from "./CodeBlock.tsx";

const meta = {
  title: "Layout/BottomPanel",
  component: BottomPanel,
  args: {
    title: "Log",
    detail: "import.log",
    actions: (
      <Button small variant="ghost">
        Close
      </Button>
    ),
    children: <CodeBlock>{"12:04 Import started\n12:05 1,204 rows read"}</CodeBlock>,
  },
  decorators: [
    (Story) => (
      <div style={{ display: "flex", flexDirection: "column", height: 480 }}>
        <p style={{ flex: 1 }}>The upper edge changes the height, with the mouse or the arrow keys.</p>
        <Story />
      </div>
    ),
  ],
} satisfies Meta<typeof BottomPanel>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const Low: Story = { args: { defaultHeight: 160 } };
