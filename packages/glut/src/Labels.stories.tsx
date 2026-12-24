import type { Meta, StoryObj } from "@storybook/react-vite";
import { ErrorSummary } from "./components/ErrorSummary.tsx";
import { Thinking } from "./components/Thinking.tsx";
import { TodoList } from "./components/TodoList.tsx";
import { LabelsProvider, type TranslatedLabels } from "./labels.ts";

const GERMAN: TranslatedLabels = {
  errorSummary: {
    title: (count) => (count === 1 ? "1 Feld prüfen:" : `${count} Felder prüfen:`),
    more: (count) => `und ${count} weitere`,
  },
  thinking: { thinking: "Denkt nach" },
  todoList: {
    pending: "Offen",
    active: "In Arbeit",
    done: "Erledigt",
    progress: (done, total) => `${done} von ${total} erledigt`,
  },
};

const meta = {
  title: "Texts/LabelsProvider",
  component: LabelsProvider,
  args: { value: GERMAN },
} satisfies Meta<typeof LabelsProvider>;
export default meta;
type Story = StoryObj<typeof meta>;

/** One provider around the application translates the texts of all components in it. */
export const German: Story = {
  render: (args) => (
    <LabelsProvider {...args}>
      <Thinking />
      <TodoList
        title="Schritte"
        items={[
          { text: "Export lesen", status: "done" },
          { text: "Datei in einem Stück schreiben", status: "active" },
        ]}
      />
      <ErrorSummary
        items={["Name", "Adresse", "Port", "Modell"].map((label) => ({ id: label, label }))}
        onSelect={() => {}}
      />
    </LabelsProvider>
  ),
};
