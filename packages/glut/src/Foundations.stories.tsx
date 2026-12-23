import type { Meta, StoryObj } from "@storybook/react-vite";

const meta = { title: "Foundations", tags: ["!autodocs"] } satisfies Meta;
export default meta;
type Story = StoryObj<typeof meta>;

const COLORS = [
  "surface-page", "surface", "surface-sunken", "ink", "ink-muted", "line", "line-strong",
  "brand", "brand-strong", "on-brand", "brand-text", "brand-tint", "petrol", "petrol-tint",
  "success", "success-tint", "warning", "warning-tint", "danger", "danger-tint",
  "chart-1", "chart-2", "chart-3", "chart-4",
];
const TYPE = [
  "display", "title-1", "title-2", "title-3", "body", "body-sm", "label", "caption", "figure-xl", "figure", "code",
];
const SPACES = ["space-1", "space-2", "space-3", "space-4", "space-5", "space-6", "space-7", "space-8"];
/** The two heights of buttons, fields and other controls. */
const HEIGHTS = ["control-sm", "control-md"];

export const Colors: Story = {
  render: () => (
    <div style={{ display: "grid", gap: 16, gridTemplateColumns: "repeat(auto-fill, minmax(150px, 1fr))" }}>
      {COLORS.map((name) => (
        <div key={name} className="caption">
          <div
            style={{
              height: 56,
              border: "1px solid var(--line)",
              borderRadius: "var(--radius-md)",
              background: `var(--${name})`,
            }}
          />
          <code style={{ display: "block", marginTop: 4 }}>--{name}</code>
        </div>
      ))}
    </div>
  ),
};

export const Typography: Story = {
  render: () => (
    <>
      {TYPE.map((name) => (
        <p key={name} className={name} style={{ margin: "0 0 16px" }}>
          {name} 201.54 €/MWh
        </p>
      ))}
    </>
  ),
};

export const Spacing: Story = {
  render: () => (
    <>
      {[...SPACES, ...HEIGHTS].map((name) => (
        <div key={name} style={{ display: "flex", alignItems: "center", gap: 16 }}>
          <code className="code" style={{ width: 110 }}>
            --{name}
          </code>
          <div style={{ width: `var(--${name})`, height: 12, background: "var(--brand)" }} />
        </div>
      ))}
    </>
  ),
};
