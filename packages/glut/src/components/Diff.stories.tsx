import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Diff, type DiffComment } from "./Diff.tsx";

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
/** A button appears at the line under the pointer; the application keeps the comments. */
export const Comments: Story = {
  render: function Comments(args) {
    const [comments, setComments] = useState<DiffComment[]>([
      { id: 0, line: 2, removed: false, text: "What if the name is empty?" },
    ]);
    return (
      <Diff
        {...args}
        comments={comments}
        onComment={(line, text) =>
          setComments((current) => [
            ...current,
            { id: Date.now(), line: (line.new ?? line.old)!, removed: line.kind === "removed", text },
          ])
        }
        onRemoveComment={(id) => setComments((current) => current.filter((other) => other.id !== id))}
      />
    );
  },
};
