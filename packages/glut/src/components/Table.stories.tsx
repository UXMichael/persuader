import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Badge } from "./Badge.tsx";
import { Panel } from "./Panel.tsx";
import { DataTable, Table, type Column, type Sorting } from "./Table.tsx";

interface Run {
  id: number;
  source: string;
  rows: number;
  done: boolean;
}

const columns: Column<Run>[] = [
  { key: "source", header: "Source", cell: (run) => <code>{run.source}</code> },
  { key: "rows", header: "Rows", numeric: true, cell: (run) => run.rows.toLocaleString("en") },
  {
    key: "state",
    header: "State",
    cell: (run) => <Badge tone={run.done ? "ok" : "info"}>{run.done ? "done" : "running"}</Badge>,
  },
];

const meta = {
  title: "Data/DataTable",
  component: DataTable<Run>,
  subcomponents: { Table },
  args: {
    label: "Imports",
    columns,
    rows: [
      { id: 1, source: "12411-0001", rows: 264614, done: true },
      { id: 2, source: "nrg_pc_204", rows: 8120, done: false },
    ],
    rowKey: (run) => run.id,
    empty: "No imports yet.",
  },
  // Tables lie on a surface, not on the page.
  decorators: [
    (Story) => (
      <Panel>
        <Story />
      </Panel>
    ),
  ],
} satisfies Meta<typeof DataTable<Run>>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const Selected: Story = { args: { selected: 2 } };
export const Empty: Story = { args: { rows: [] } };
/** The application orders the rows. */
export const Sortable: Story = {
  render: function Sorted(args) {
    const [sorting, setSorting] = useState<Sorting>({ key: "rows", descending: true });
    const sign = sorting.descending ? -1 : 1;
    const rows = [...args.rows].sort((a, b) => sign * (a.rows - b.rows));
    return (
      <DataTable
        {...args}
        columns={columns.map((column) => ({ ...column, sortable: column.key === "rows" }))}
        rows={rows}
        sorting={sorting}
        onSort={setSorting}
      />
    );
  },
};
export const Properties: Story = {
  render: () => (
    <Table>
      <tbody>
        <tr>
          <th scope="row">Folder</th>
          <td>/home/me/project</td>
        </tr>
        <tr>
          <th scope="row">Model</th>
          <td>
            <code>ollama/qwen3</code>
          </td>
        </tr>
      </tbody>
    </Table>
  ),
};
