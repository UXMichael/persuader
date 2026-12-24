import type { Meta, StoryObj } from "@storybook/react-vite";
import { BarChart, type Bar } from "./BarChart.tsx";

const amounts = [0.42, 1.31, 0, 2.86, 1.94, 0.18, 0.93];
const week: Bar[] = amounts.map((value, index) => ({
  key: String(index),
  tick: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][index]!,
  label: `December ${14 + index}`,
  value,
  details: [`${Math.round(value * 31)} requests`],
}));

const meta = {
  title: "Data/BarChart",
  component: BarChart,
  args: { label: "Costs by day in US dollars", bars: week, format: (value: number) => `$${value.toFixed(2)}` },
} satisfies Meta<typeof BarChart>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
/** Only some days have a label; the tooltip names each one. */
export const Month: Story = {
  args: {
    label: "Tokens by day",
    format: (value) => new Intl.NumberFormat("en", { notation: "compact" }).format(value),
    bars: Array.from({ length: 30 }, (_, index) => ({
      key: String(index),
      tick: `Dec ${index + 1}`,
      value: Math.round(90_000 * (1 + Math.sin(index / 3)) * (index % 7 < 5 ? 1 : 0.1)),
    })),
  },
};
export const Empty: Story = {
  args: { bars: week.map((bar) => ({ ...bar, value: 0 })), empty: "Nothing was used in this period." },
};
