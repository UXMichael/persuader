import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Badge } from "./Badge.tsx";
import { TeamChart, type TeamChartAgent } from "./TeamChart.tsx";

const lead: TeamChartAgent = {
  id: "lead",
  name: "teamlead",
  badge: <Badge tone="brand">Leads the team</Badge>,
  detail: "claude-sonnet-4-6 · Code",
  text: "Split the request into tasks. Let the database expert check every query and the reviewer read the result before you answer.",
  facts: [
    { label: "MCP tools", tags: [], note: "Shared: github, wiki" },
    { label: "Knowledge", tags: [], note: "Shared: 12 documents" },
  ],
};
const members: TeamChartAgent[] = [
  {
    id: "dba",
    name: "dba",
    detail: "qwen3-coder · Code",
    text: "You know the schema of the shop and write fast, safe SQL.",
    facts: [
      { label: "MCP tools", tags: [{ label: "postgres", count: 7 }], note: "Only its own" },
      {
        label: "Knowledge",
        tags: [{ label: "schema.md" }, { label: "naming-conventions-for-tables-and-columns.pdf" }],
        note: "Shared: 12 documents",
      },
    ],
  },
  {
    id: "reviewer",
    name: "reviewer",
    detail: "claude-opus-4-6 · Ask",
    text: "Look for bugs and missing tests. Do not edit files.",
    facts: [
      { label: "MCP tools", tags: [{ label: "sonar", problem: "not connected" }], note: "Shared: github, wiki" },
      { label: "Knowledge", tags: [], note: "None" },
    ],
  },
];

const meta = {
  title: "Tools/TeamChart",
  component: TeamChart,
  args: { label: "Team", lead, members, value: "dba", onChange: () => {} },
  render: function Controlled(args) {
    const [value, setValue] = useState(args.value);
    return (
      <div style={{ maxWidth: 760 }}>
        <TeamChart {...args} value={value} onChange={setValue} />
      </div>
    );
  },
} satisfies Meta<typeof TeamChart>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const LeadOnly: Story = { args: { members: [], value: null } };
/** The facts of an agent go below each other. */
export const Narrow: Story = {
  render: (args) => (
    <div style={{ maxWidth: 340 }}>
      <TeamChart {...args} />
    </div>
  ),
};
