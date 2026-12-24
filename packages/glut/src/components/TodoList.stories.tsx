import type { Meta, StoryObj } from "@storybook/react-vite";
import { TodoList } from "./TodoList.tsx";

const meta = {
  title: "Tools/TodoList",
  component: TodoList,
  args: {
    title: "Steps",
    items: [
      { text: "Read how the export is built", status: "done" },
      { text: "Write the file in one piece", status: "active" },
      { text: "Add a test for Safari", status: "pending" },
      { text: "Run all tests", status: "pending" },
    ],
  },
} satisfies Meta<typeof TodoList>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
/** The current step stays visible. */
export const Collapsed: Story = { args: { defaultOpen: false } };
export const Finished: Story = {
  args: { items: meta.args.items.map(({ text }) => ({ text, status: "done" as const })) },
};
export const OtherLanguage: Story = {
  args: {
    title: "Schritte",
    items: [
      { text: "Export lesen", status: "done" },
      { text: "Datei in einem Stück schreiben", status: "active" },
    ],
    labels: {
      pending: "Offen",
      active: "In Arbeit",
      done: "Erledigt",
      progress: (done, total) => `${done} von ${total} erledigt`,
    },
  },
};
