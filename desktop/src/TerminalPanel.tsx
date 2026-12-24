// The user's terminal in the folder of a task. The shell runs on the Rust side
// (src-tauri/src/terminal.rs); it goes on while the panel is hidden.
import { BottomPanel, Button } from "@uxmichael/glut";
import { Terminal, type TerminalHandle } from "@uxmichael/glut/terminal";
import { useEffect, useRef, useState } from "react";
import {
  acknowledgeTerminal,
  closeTerminal,
  openLink,
  openTerminal,
  resizeTerminal,
  writeTerminal,
  type TerminalEvent,
  type TerminalSize,
} from "./api";
import { visible } from "./chat";
import { t as translate, useTexts } from "./i18n";

export function TerminalPanel(props: {
  task: string;
  folder: string;
  hidden: boolean;
  onHide: () => void;
  onClose: () => void;
}) {
  const t = useTexts();
  const { task, folder, hidden, onHide, onClose } = props;
  const screen = useRef<TerminalHandle>(null);
  const size = useRef<TerminalSize | null>(null);
  // The running shell; what an earlier one still reports is ignored.
  const shell = useRef<Promise<number> | null>(null);
  const [ended, setEnded] = useState(false);

  const start = (first: TerminalSize) => {
    setEnded(false);
    const mine = openTerminal(task, folder, first, (event: TerminalEvent) => {
      if (shell.current !== mine) return;
      if (event.type === "output") {
        const { text, bytes } = event;
        screen.current?.write(text, () => void mine.then((id) => acknowledgeTerminal(task, id, bytes)));
        return;
      }
      shell.current = null;
      screen.current?.write(`\r\n${translate("chat:terminal.ended", { code: event.code })}\r\n`);
      setEnded(true);
    });
    shell.current = mine;
    mine.catch((reason) => {
      if (shell.current !== mine) return;
      shell.current = null;
      screen.current?.write(`${visible(String(reason))}\r\n`);
      setEnded(true);
    });
  };

  useEffect(
    () => () => {
      shell.current = null;
      size.current = null;
      void closeTerminal(task);
    },
    [task],
  );
  useEffect(() => {
    if (!hidden) screen.current?.focus();
  }, [hidden]);

  return (
    <BottomPanel
      className="terminal"
      title={t("chat:terminal.title")}
      detail={<bdi title={folder}>{folder}</bdi>}
      resizeLabel={t("chat:terminal.height")}
      hidden={hidden}
      actions={
        <>
          {ended && (
            <Button
              small
              onClick={() => {
                screen.current?.reset();
                if (size.current) start(size.current);
                screen.current?.focus();
              }}
            >
              {t("chat:terminal.restart")}
            </Button>
          )}
          <Button small variant="ghost" title={t("chat:terminal.hideHint")} onClick={onHide}>
            {t("hide")}
          </Button>
          <Button small variant="ghost" title={t("chat:terminal.closeHint")} onClick={onClose}>
            {t("close")}
          </Button>
        </>
      }
    >
      <Terminal
        ref={screen}
        label={t("chat:terminal.title")}
        onInput={(text) => void shell.current?.then((id) => writeTerminal(task, id, text)).catch(() => {})}
        onResize={(next) => {
          const first = size.current === null;
          size.current = next;
          if (first) start(next);
          else void shell.current?.then((id) => resizeTerminal(task, id, next)).catch(() => {});
        }}
        onLink={(url) => void openLink(url)}
      />
    </BottomPanel>
  );
}
