import type { Meta, StoryObj } from "@storybook/react-vite";
import { useRef } from "react";
import "../styles/terminal.css";
import { Terminal, type TerminalHandle, type TerminalProps } from "./Terminal.tsx";

const PROMPT = "\x1b[32mshop\x1b[0m $ ";
const START = [
  `${PROMPT}pnpm test`,
  " \x1b[32m✓\x1b[0m export.test.ts \x1b[90m(12 tests)\x1b[0m",
  " \x1b[31m✗\x1b[0m safari.test.ts \x1b[90m(1 failed)\x1b[0m",
  "\x1b[33mwarning\x1b[0m the report was not written",
  PROMPT,
].join("\r\n");

/** Stands in for a program: it only repeats what is typed. */
function Echo(props: Partial<TerminalProps>) {
  const terminal = useRef<TerminalHandle>(null);
  const started = useRef(false);
  return (
    <div style={{ height: 260 }}>
      <Terminal
        label="Terminal"
        {...props}
        ref={terminal}
        onInput={(text) => terminal.current?.write(text === "\r" ? `\r\n${PROMPT}` : text)}
        onResize={() => {
          if (started.current) return;
          started.current = true;
          queueMicrotask(() => terminal.current?.write(START));
        }}
      />
    </div>
  );
}

const meta = {
  title: "Tools/Terminal",
  component: Terminal,
  args: { label: "Terminal", onInput: () => {}, onResize: () => {} },
  render: (args) => <Echo {...args} />,
} satisfies Meta<typeof Terminal>;
export default meta;

export const Default: StoryObj<typeof meta> = {};
