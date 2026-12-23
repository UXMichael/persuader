import type { Meta, StoryObj } from "@storybook/react-vite";
import { Message } from "./Message.tsx";

const meta = {
  title: "Tools/Message",
  component: Message,
  args: { "aria-label": "You", children: "Rename the function.\nKeep the tests." },
} satisfies Meta<typeof Message>;
export default meta;
type Story = StoryObj<typeof meta>;

export const Own: Story = { args: { own: true } };
export const Answer: Story = {
  args: {
    "aria-label": "Assistant",
    children: (
      <>
        <h3>Done</h3>
        <p>
          <code>greet</code> is now called <code>welcome</code>.
        </p>
        <pre tabIndex={0}>
          <code>welcome("Ada")</code>
        </pre>
      </>
    ),
  },
};
