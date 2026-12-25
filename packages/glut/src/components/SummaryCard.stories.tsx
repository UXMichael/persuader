import type { Meta, StoryObj } from "@storybook/react-vite";
import { fn } from "storybook/test";
import { Badge } from "./Badge.tsx";
import { SummaryCard, SummaryGrid } from "./SummaryCard.tsx";

const meta = {
  title: "Data/SummaryCard",
  component: SummaryCard,
  subcomponents: { SummaryGrid },
  args: {
    title: "Web shop",
    badge: <Badge tone="info">Working</Badge>,
    detail: "Team web",
    figures: [
      { label: "Ready", value: 3 },
      { label: "In progress", value: 1 },
      { label: "Review", value: 2 },
    ],
    onOpen: fn(),
  },
  render: (args) => (
    <SummaryGrid>
      <SummaryCard {...args} />
    </SummaryGrid>
  ),
} satisfies Meta<typeof SummaryCard>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const Short: Story = { args: { badge: undefined, figures: [] } };
export const Grid: Story = {
  render: (args) => (
    <SummaryGrid>
      <SummaryCard {...args} />
      <SummaryCard {...args} title="Server" badge={<Badge>Paused</Badge>} detail="Team backend" />
      <SummaryCard {...args} title="A long name that does not fit into one line of the card" badge={<Badge tone="warn">Needs a decision</Badge>} />
    </SummaryGrid>
  ),
};
