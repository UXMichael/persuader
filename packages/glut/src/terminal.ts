// `@uxmichael/glut/terminal`: apart from index.ts, because it brings a terminal
// emulator (@xterm/xterm) that most applications do not need.
export {
  Terminal,
  type TerminalHandle,
  type TerminalProps,
  type TerminalSize,
} from "./components/Terminal.tsx";
