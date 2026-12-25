import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Typeahead, type TypeaheadOption } from "./Typeahead.tsx";

const providers: TypeaheadOption[] = [
  { value: "anthropic", label: "Anthropic", detail: "anthropic" },
  { value: "lm_studio", label: "LM Studio", detail: "lm_studio" },
  { value: "mistral", label: "Mistral AI", detail: "mistral" },
  { value: "ollama", label: "Ollama", detail: "ollama" },
  { value: "openai", label: "OpenAI", detail: "openai" },
  { value: "hosted", label: "Hosted", problem: "needs model_prefixes" },
];

const meta = {
  title: "Forms/Typeahead",
  component: Typeahead,
  // The field around it is part of the example, not of the component.
  parameters: { fieldLabel: "Provider" },
  args: { id: "provider", options: providers, value: "ollama", placeholder: "Search providers", onChange: () => {} },
  render: function Controlled(args, { parameters }) {
    const [value, setValue] = useState(args.value);
    return (
      <div className="g-field" style={{ maxWidth: 420, minHeight: 320 }}>
        <label htmlFor={args.id}>{parameters.fieldLabel as string}</label>
        <Typeahead {...args} value={value} onChange={setValue} />
      </div>
    );
  },
} satisfies Meta<typeof Typeahead>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};
export const LongList: Story = {
  parameters: { fieldLabel: "Model" },
  args: {
    id: "model",
    placeholder: "Search models",
    value: "",
    options: Array.from({ length: 500 }, (_, index) => ({ value: `${index}`, label: `Model ${index}` })),
  },
};
export const FreeText: Story = {
  name: "Free text without a list",
  parameters: { fieldLabel: "Model" },
  args: { id: "free", options: null, value: "my-model" },
};
/** For toolbars: named by `label` instead of a visible label. */
export const Quiet: Story = {
  args: { quiet: true, label: "Provider" },
  render: function Toolbar(args) {
    const [value, setValue] = useState(args.value);
    return (
      <div style={{ display: "flex", minHeight: 320 }}>
        <Typeahead {...args} value={value} onChange={setValue} />
      </div>
    );
  },
};
export const QuietUnavailable: Story = { ...Quiet, args: { ...Quiet.args, disabled: true } };
export const German: Story = {
  parameters: { fieldLabel: "Anbieter" },
  args: {
    id: "anbieter",
    placeholder: "Anbieter suchen",
    labels: {
      noMatch: "Kein Treffer",
      more: (count) => `${count} weitere, zum Eingrenzen tippen`,
    },
  },
};
