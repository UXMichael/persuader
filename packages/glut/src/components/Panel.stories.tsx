import type { Meta, StoryObj } from "@storybook/react-vite";
import { Button } from "./Button.tsx";
import { Panel } from "./Panel.tsx";
import { Stat, StatGroup } from "./Stat.tsx";

const meta = {
  title: "Layout/Panel",
  component: Panel,
  args: {
    title: "Spot price",
    subtitle: "Day-ahead, Germany",
    actions: <Button small>Show table</Button>,
    footer: <span>Source: example data, as of 22 Dec 2026</span>,
    children: (
      <StatGroup>
        <Stat live label="Now" value="201.54" unit="€/MWh" note="2 pm to 3 pm" />
        <Stat label="Average" value="96.10" unit="€/MWh" note="today" />
      </StatGroup>
    ),
  },
} satisfies Meta<typeof Panel>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const ContentOnly: Story = {
  args: { title: undefined, subtitle: undefined, actions: undefined, footer: undefined },
};
/** For the parts of a page that has a title itself. */
export const Small: Story = { args: { small: true, footer: undefined } };
