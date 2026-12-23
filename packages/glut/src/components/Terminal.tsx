import { FitAddon } from "@xterm/addon-fit";
import { Terminal as Xterm, type ITheme } from "@xterm/xterm";
import { useEffect, useImperativeHandle, useRef, type Ref } from "react";
import { classes } from "../classes.ts";

export interface TerminalSize {
  rows: number;
  cols: number;
}

export interface TerminalHandle {
  /** Shows output with its control sequences; `done` is called once it is drawn. */
  write: (text: string, done?: () => void) => void;
  /** Empties it, for the next program. */
  reset: () => void;
  focus: () => void;
}

export interface TerminalProps {
  /** Names it for screen readers. */
  label: string;
  ref?: Ref<TerminalHandle>;
  /** What the user types, to be passed on to the program. */
  onInput: (text: string) => void;
  /** Called with the first size, too, before anything is written. */
  onResize: (size: TerminalSize) => void;
  /** Called with a web address that a program shows as a link. Without it links do nothing. */
  onLink?: (url: string) => void;
  /** Lines kept above the visible ones. */
  scrollback?: number;
  className?: string;
}

/** The theme from the tokens of Glut, so it follows light and dark. */
function themeOf(element: Element): ITheme {
  const style = getComputedStyle(element);
  const color = (token: string) => style.getPropertyValue(token).trim() || undefined;
  const [ink, muted, surface] = [color("--ink"), color("--ink-muted"), color("--surface")];
  return {
    background: surface,
    foreground: ink,
    cursor: color("--brand"),
    cursorAccent: surface,
    selectionBackground: color("--line-strong"),
    selectionForeground: surface,
    black: color("--line"),
    brightBlack: muted,
    white: ink,
    brightWhite: ink,
    red: color("--danger"),
    brightRed: color("--danger"),
    green: color("--success"),
    brightGreen: color("--success"),
    yellow: color("--warning"),
    brightYellow: color("--warning"),
    blue: color("--petrol"),
    brightBlue: color("--petrol"),
    magenta: color("--chart-4"),
    brightMagenta: color("--chart-4"),
    cyan: color("--petrol"),
    brightCyan: color("--petrol"),
  };
}

/**
 * The screen of a terminal. It draws and takes input; the application runs the program. It fills its
 * parent, which needs a height. Load `terminal.css` for it.
 */
export function Terminal(props: TerminalProps) {
  const { label, ref, scrollback = 5000, className } = props;
  const element = useRef<HTMLDivElement>(null);
  const terminal = useRef<Xterm | null>(null);
  const handlers = useRef(props);
  handlers.current = props;

  useEffect(() => {
    const parent = element.current!;
    const xterm = new Xterm({
      fontFamily: getComputedStyle(parent).getPropertyValue("--font-mono") || "monospace",
      fontSize: 13,
      lineHeight: 1.25,
      scrollback,
      theme: themeOf(parent),
      // Programs choose colors for a dark screen; this keeps them readable.
      minimumContrastRatio: 4.5,
      linkHandler: {
        activate: (_, url) => {
          if (/^https?:/i.test(url)) handlers.current.onLink?.(url);
        },
      },
    });
    const fit = new FitAddon();
    xterm.loadAddon(fit);
    xterm.open(parent);
    terminal.current = xterm;
    xterm.textarea?.setAttribute("aria-label", handlers.current.label);

    let size = "";
    const resize = () => {
      // Hidden, it has no size; the program keeps the old one.
      if (parent.clientWidth === 0 || parent.clientHeight === 0) return;
      fit.fit();
      const { rows, cols } = xterm;
      if (size === `${rows}x${cols}`) return;
      size = `${rows}x${cols}`;
      handlers.current.onResize({ rows, cols });
    };
    resize();
    const sizes = new ResizeObserver(resize);
    sizes.observe(parent);
    // The width of a letter changes when the font has arrived.
    void document.fonts?.ready.then(() => terminal.current === xterm && resize());
    const themes = new MutationObserver(() => (xterm.options.theme = themeOf(parent)));
    themes.observe(document.documentElement, { attributeFilter: ["data-theme"] });
    const input = xterm.onData((text) => handlers.current.onInput(text));
    return () => {
      terminal.current = null;
      input.dispose();
      sizes.disconnect();
      themes.disconnect();
      xterm.dispose();
    };
  }, [scrollback]);

  useImperativeHandle(
    ref,
    () => ({
      write: (text, done) => terminal.current?.write(text, done),
      reset: () => terminal.current?.reset(),
      focus: () => terminal.current?.focus(),
    }),
    [],
  );

  return <div className={classes("g-terminal", className)} role="group" aria-label={label} ref={element} />;
}
