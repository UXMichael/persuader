import type { Meta, StoryObj } from "@storybook/react-vite";
import { Approval } from "./Approval.tsx";
import { Button } from "./Button.tsx";
import { CodeBlock } from "./CodeBlock.tsx";
import { Diff } from "./Diff.tsx";

const meta = {
  title: "Tools/Approval",
  component: Approval,
  args: {
    label: "Approval needed",
    title: "Run this command?",
    kind: "Command",
    tone: "warn",
    actions: [
      { id: "allow", label: "Allow", variant: "primary" },
      { id: "reject", label: "Reject" },
    ],
    onDecide: () => {},
  },
} satisfies Meta<typeof Approval>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Command: Story = {
  args: {
    children: <CodeBlock wrap>npm run build && npm test</CodeBlock>,
    more: <Button variant="ghost">Add a rule…</Button>,
  },
};

export const Edit: Story = {
  args: {
    title: "Edit src/greeting.ts",
    kind: "Edit",
    tone: "info",
    children: (
      <Diff
        title="src/greeting.ts"
        oldText={'export const greet = () => "Hello";\n'}
        newText={'export const greet = (name: string) => `Hello ${name}`;\n'}
      />
    ),
    note: "“Allow all edits” covers every later change until the assistant stops.",
    actions: [
      { id: "allow", label: "Allow", variant: "primary" },
      { id: "always", label: "Allow all edits" },
      { id: "reject", label: "Reject" },
    ],
  },
};
