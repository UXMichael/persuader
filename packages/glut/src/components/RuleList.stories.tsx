import type { Meta, StoryObj } from "@storybook/react-vite";
import { Button } from "./Button.tsx";
import { Select } from "./Field.tsx";
import { Rule, RuleList } from "./RuleList.tsx";

const meta = { title: "Forms/RuleList", component: RuleList } satisfies Meta<typeof RuleList>;
export default meta;
type Story = StoryObj<typeof meta>;

const choice = (name: string, value: string) => (
  <Select aria-label={name} defaultValue={value}>
    <option value="">Default (ask)</option>
    <option>always</option>
    <option>ask</option>
    <option>never</option>
  </Select>
);

export const Tools: Story = {
  render: () => (
    <RuleList aria-label="Tools">
      <Rule name="read_file" description="Reads a file of the project.">
        {choice("read_file", "always")}
      </Rule>
      <Rule name="fetch_url" description="Reads a web page." origin="from User config">
        {choice("fetch_url", "")}
      </Rule>
      <Rule name="calendar/*">
        {choice("calendar/*", "never")}
        <Button aria-label="Remove calendar/*">Remove</Button>
      </Rule>
    </RuleList>
  ),
};
