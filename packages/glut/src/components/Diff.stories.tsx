import type { Meta, StoryObj } from "@storybook/react-vite";
import { Diff } from "./Diff.tsx";

const meta = {
  title: "Tools/Diff",
  component: Diff,
  args: {
    title: "Edit greeting.py",
    path: "/home/me/project/greeting.py",
    oldText: "def greet(name):\n    print('Hello')\n\ngreet('Ada')\n",
    newText: "def greet(name):\n    print(f'Hello {name}')\n\ngreet('Ada')\n",
  },
} satisfies Meta<typeof Diff>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Changed: Story = {};
export const NewFile: Story = { args: { title: "Create greeting.py", oldText: null } };
export const Unchanged: Story = {
  args: { oldText: "the same\n", newText: "the same\n" },
};
