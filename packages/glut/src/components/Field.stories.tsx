import type { Meta, StoryObj } from "@storybook/react-vite";
import { Button } from "./Button.tsx";
import { Checkbox, Field, FieldError, Input, Radio, Select, Textarea } from "./Field.tsx";
import { Segment } from "./Segment.tsx";

const meta = {
  title: "Forms/Field",
  component: Field,
  subcomponents: { FieldError, Input, Textarea, Select, Checkbox, Radio },
  args: {
    label: "Description",
    hint: "One line that everyone sees.",
    children: (control) => <Input {...control} placeholder="What it is about" />,
  },
  decorators: [
    (Story) => (
      <div style={{ maxWidth: 420 }}>
        <Story />
      </div>
    ),
  ],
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
export const ChoiceWithError: Story = {
  args: {
    label: "Interval",
    error: "This is required.",
    children: (control) => (
      <Select {...control}>
        <option>Not set</option>
        <option>Hour</option>
      </Select>
    ),
  },
};
export const Multiline: Story = {
  args: { label: "Notes", hint: "Everyone in the project can read them.", children: (control) => <Textarea {...control} rows={4} /> },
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
/** Fields, buttons and segments have the same height, so they line up in a row. */
export const InARow: Story = {
  decorators: [(Story) => <div style={{ width: "max-content" }}>{Story()}</div>],
  render: () => (
    <div style={{ display: "flex", alignItems: "end", gap: 12 }}>
      <Field label="Table">{(control) => <Input {...control} code defaultValue="12411-0001" />}</Field>
      <Field label="Region">
        {(control) => (
          <Select {...control}>
            <option>Germany</option>
            <option>France</option>
          </Select>
        )}
      </Field>
      <Segment
        label="Period"
        options={[
          { value: "month", label: "Month" },
          { value: "year", label: "Year" },
        ]}
        value="month"
        onChange={() => {}}
      />
      <Button variant="primary">Start import</Button>
    </div>
  ),
};
/** Lower, for toolbars and above lists. */
export const Small: Story = {
  render: () => <Input small type="search" aria-label="Search settings" placeholder="Search settings" />,
};
/** Without a border and as wide as the value, for toolbars. It still needs a name and a tooltip. */
export const Quiet: Story = {
  render: () => (
    <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
      <Select quiet aria-label="Mode" title="Mode">
        <option>Code</option>
        <option>Architect</option>
      </Select>
      <Select quiet aria-label="Region" title="Region" disabled>
        <option>Germany</option>
      </Select>
      <Button small>Stop</Button>
    </div>
  ),
};
export const Unavailable: Story = {
  args: {
    label: "Port",
    hint: "The server is running.",
    children: (control) => <Input {...control} defaultValue="8080" disabled />,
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
