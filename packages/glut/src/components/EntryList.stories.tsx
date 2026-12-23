import type { Meta, StoryObj } from "@storybook/react-vite";
import { Badge } from "./Badge.tsx";
import { Button } from "./Button.tsx";
import { CodeBlock } from "./CodeBlock.tsx";
import { Disclosure } from "./Disclosure.tsx";
import { Entry, EntryList } from "./EntryList.tsx";
import { Panel } from "./Panel.tsx";

const meta = { title: "Data/EntryList", component: EntryList } satisfies Meta<typeof EntryList>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Extensions: Story = {
  render: () => (
    <Panel small title="Installed">
      <EntryList aria-label="Installed">
        <Entry
          title="playwright"
          meta="1.0.0"
          badges={<Badge tone="warn">Not allowed yet</Badge>}
          description="Lets the agent open web pages in a browser."
          actions={
            <>
              <Button small variant="primary" aria-label="Allow playwright">
                Allow
              </Button>
              <Button small aria-label="Remove playwright">
                Remove
              </Button>
            </>
          }
        >
          <Disclosure open summary="What it contains">
            <CodeBlock>npx -y @playwright/mcp</CodeBlock>
          </Disclosure>
        </Entry>
        <Entry
          title="code-review"
          meta="1.0.0"
          badges={<Badge tone="ok">On</Badge>}
          description="Reviews changes for bugs."
          actions={
            <Button small aria-label="Turn off code-review">
              Turn off
            </Button>
          }
        />
      </EntryList>
    </Panel>
  ),
};

/** Only a title and a text, for example to choose from. */
export const Plain: Story = {
  render: () => (
    <EntryList aria-label="Printers">
      <Entry title="Office" description="Second floor" actions={<Button small>Add Office</Button>} />
      <Entry title="Workshop" description="Next to the entrance" actions={<Button small>Add Workshop</Button>} />
    </EntryList>
  ),
};
