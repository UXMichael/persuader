import type { Meta, StoryObj } from "@storybook/react-vite";
import { Button } from "./Button.tsx";
import { Checkbox } from "./Field.tsx";
import { FileActions, FileList, FileName, FileOption } from "./FileList.tsx";

const meta = {
  title: "Tools/FileList",
  component: FileList,
  subcomponents: { FileName, FileActions, FileOption },
  decorators: [
    (Story) => (
      <div style={{ maxWidth: 320 }}>
        <Story />
      </div>
    ),
  ],
} satisfies Meta<typeof FileList>;
export default meta;
type Story = StoryObj<typeof meta>;

export const WithActions: Story = {
  args: {
    children: ["main.rs", "config.rs"].map((name) => (
      <li key={name}>
        <FileName name={name} detail="src/" />
        <FileActions size="1,204 tokens">
          <Checkbox aria-label={`${name} is read-only`}>Read-only</Checkbox>
          <Button small variant="ghost" aria-label={`Remove ${name}`}>
            Remove
          </Button>
        </FileActions>
      </li>
    )),
  },
};
export const Options: Story = {
  args: {
    children: ["Fix the parser", "Add tests"].map((name) => (
      <li key={name}>
        <FileOption>
          <FileName name={name} detail="Dec 22, 2026, 2:45 PM" />
        </FileOption>
      </li>
    )),
  },
};
