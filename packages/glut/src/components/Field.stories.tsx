import type { Meta, StoryObj } from "@storybook/react-vite";
import { Checkbox, Field, Input, Radio, Select, Textarea } from "./Field.tsx";

const meta = {
  title: "Forms/Field",
  component: Field,
  subcomponents: { Input, Textarea, Select, Checkbox, Radio },
  args: {
    label: "Description",
    hint: "One line that everyone sees.",
    children: (control) => <Input {...control} placeholder="What it is about" />,
  },
} satisfies Meta<typeof Field>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Text: Story = {};
export const WithError: Story = {
  args: {
    label: "Port",
    error: "Enter a number from 1 to 65535.",
    children: (control) => <Input {...control} defaultValue="80a" />,
  },
};
export const Multiline: Story = {
  args: { label: "Text", children: (control) => <Textarea {...control} rows={4} /> },
};
export const Code: Story = {
  args: {
    label: "Headers",
    hint: "As JSON.",
    children: (control) => <Textarea {...control} code rows={3} defaultValue={'{\n  "Accept": "text/csv"\n}'} />,
  },
};
export const Choice: Story = {
  args: {
    label: "Interval",
    hint: undefined,
    children: (control) => (
      <Select {...control}>
        <option>Hour</option>
        <option>Day</option>
        <option>Month</option>
      </Select>
    ),
  },
};
export const Checkboxes: Story = {
  render: () => (
    <>
      <Checkbox defaultChecked>Read-only</Checkbox>
      <Checkbox>Include hidden files</Checkbox>
      <Checkbox disabled>Not available</Checkbox>
    </>
  ),
};
export const Radios: Story = {
  render: () => (
    <div role="radiogroup" aria-label="The config applies to">
      <Radio name="target" defaultChecked>
        Whole repository
      </Radio>
      <Radio name="target">Only this folder</Radio>
    </div>
  ),
};
