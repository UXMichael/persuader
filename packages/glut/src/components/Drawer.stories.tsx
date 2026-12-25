import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { Badge } from "./Badge.tsx";
import { Button } from "./Button.tsx";
import { Drawer } from "./Drawer.tsx";
import { Field, Textarea } from "./Field.tsx";

const meta = {
  title: "Layout/Drawer",
  component: Drawer,
  args: {
    title: "Export button does nothing in Safari",
    meta: (
      <>
        <Badge tone="danger">Bug</Badge> #4
      </>
    ),
    onClose: () => {},
    children: (
      <Field label="Description">
        {(control) => <Textarea {...control} rows={5} defaultValue="Since the last release. Other browsers are fine." />}
      </Field>
    ),
  },
  render: function Controlled(args) {
    const [open, setOpen] = useState(true);
    return (
      <div style={{ position: "relative", height: 420 }}>
        <Button onClick={() => setOpen(true)}>Show details</Button>
        {open && <Drawer {...args} onClose={() => setOpen(false)} />}
      </div>
    );
  },
} satisfies Meta<typeof Drawer>;
export default meta;

export const Default: StoryObj<typeof meta> = {};
