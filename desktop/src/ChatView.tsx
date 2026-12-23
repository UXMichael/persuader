import {
  memo,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent,
} from "react";
import Markdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import type { Agent } from "./agent";
import { openLink, type Command, type Permission } from "./api";
import { visible, type Item, type ToolItem } from "./chat";
import type { Json } from "./config";
import { DiffView } from "./DiffView";
import { SidePanel } from "./SidePanel";
import { Button } from "./ui";

const plugins = [remarkGfm];

// Model output is untrusted: react-markdown drops raw HTML, links open in the
// browser, and images are not loaded, because their address could carry data.
const components: Components = {
  a: ({ href, children }) => {
    const open = (event: MouseEvent) => {
      event.preventDefault();
      if (href && /^https?:/i.test(href)) void openLink(href);
    };
    return (
      <a href={href} title={href} onClick={open} onAuxClick={open}>
        {children}
      </a>
    );
  },
  img: ({ alt, src }) => <span className="origin">[image: {alt || String(src ?? "")}]</span>,
};

const TOOL_STATUS: Record<string, string> = {
  pending: "running",
  in_progress: "running",
  completed: "done",
  failed: "failed",
};

const TOOL_BADGE: Record<string, string> = {
  pending: "g-badge--info",
  in_progress: "g-badge--info",
  completed: "g-badge--ok",
  failed: "g-badge--danger",
};

/** Arguments as text; see `visible` for why some characters are escaped. */
const showInput = (input: Json) =>
  visible(typeof input === "string" ? input : JSON.stringify(input, null, 2));

function ToolCall({ item }: { item: ToolItem }) {
  const { title, status, input, output, diffs } = item;
  if (diffs.length > 0) {
    return diffs.map((file) => <DiffView key={file.path} title={visible(title)} file={file} />);
  }
  const state = (
    <span className={`g-badge ${TOOL_BADGE[status] ?? ""}`}>{TOOL_STATUS[status] ?? status}</span>
  );
  const hasInput = input !== undefined && input !== null;
  if (!hasInput && output === "") {
    return (
      <p>
        {visible(title)} {state}
      </p>
    );
  }
  return (
    <details className="g-disclosure tool">
      <summary>
        {visible(title)} {state}
      </summary>
      <div className="g-disclosure__body">
        {hasInput && (
          <>
            <h4>Arguments</h4>
            <pre className="g-codeblock g-codeblock--wrap">{showInput(input)}</pre>
          </>
        )}
        {output !== "" && (
          <>
            <h4>Output</h4>
            <pre className="g-codeblock g-codeblock--wrap">{output}</pre>
          </>
        )}
      </div>
    </details>
  );
}

/** Memoized, so a growing answer does not render the older ones again. */
const Message = memo(function Message({ item }: { item: Item }) {
  switch (item.kind) {
    case "user":
      return (
        <article className="g-message g-message--user" aria-label="You">
          {item.text}
        </article>
      );
    case "agent":
      return (
        <article className="g-message" aria-label="persuader">
          <Markdown remarkPlugins={plugins} components={components}>
            {item.text}
          </Markdown>
        </article>
      );
    case "thought":
      return (
        <details className="g-disclosure">
          <summary>Thoughts</summary>
          <div className="g-disclosure__body thought">{item.text}</div>
        </details>
      );
    case "tool":
      return <ToolCall item={item} />;
    case "note":
      return <p className={item.error ? "note error" : "note"}>{item.text}</p>;
  }
});

/** The next question replaces the last one; a double click must not hit both. */
const DECISION_DELAY = 500;

/**
 * Asks for a decision. It takes no focus: a key pressed while typing must not
 * approve anything.
 */
function Approval({ permission, onDecide }: { permission: Permission; onDecide: Agent["decide"] }) {
  const { title, input, options } = permission;
  const [armed, setArmed] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setArmed(true), DECISION_DELAY);
    return () => window.clearTimeout(timer);
  }, []);
  const reject = options.find((option) => option.kind.startsWith("reject")) ?? null;
  const allow = options.filter((option) => option.kind.startsWith("allow"));
  const always = allow.find((option) => option.kind === "allow_always");
  return (
    <section className="approval" aria-label="Approval needed">
      <div role="alert">
        <h3 className="title-3">{visible(title)}</h3>
      </div>
      {input !== null && (
        <pre className="g-codeblock g-codeblock--wrap" tabIndex={0} aria-label="Arguments">
          {showInput(input)}
        </pre>
      )}
      {always && (
        <p className="description">
          “{always.name}” covers every later call of this tool, with any arguments, until the agent
          stops.
        </p>
      )}
      <div className="row">
        {allow.map((option) => (
          <Button key={option.optionId} disabled={!armed} onClick={() => void onDecide(permission, option)}>
            {option.name}
          </Button>
        ))}
        <Button disabled={!armed} onClick={() => void onDecide(permission, reject)}>
          {reject?.name ?? "Reject"}
        </Button>
      </div>
    </section>
  );
}

/** The commands that complete `text`, as long as only a name is typed. */
const completions = (commands: Command[], text: string) =>
  /^\/\S*$/.test(text) ? commands.filter(({ name }) => name.startsWith(text.slice(1))) : [];

export function ChatView(props: { agent: Agent; project: string; hidden: boolean }) {
  const { agent, project, hidden } = props;
  const { status, items, busy, permissions, decide, send, cancel, changeMode, commands } = agent;
  const [text, setText] = useState("");
  // The marked command; -1 when Escape closed the list.
  const [marked, setMarked] = useState(0);
  const field = useRef<HTMLTextAreaElement>(null);
  const log = useRef<HTMLDivElement>(null);
  // Follows the answer until the user scrolls up to read.
  const following = useRef(true);
  const ready = status.state === "ready";
  const matches = marked < 0 ? [] : completions(commands, text);

  useLayoutEffect(() => {
    if (following.current && log.current) log.current.scrollTop = log.current.scrollHeight;
  }, [items, hidden]);

  const submit = () => {
    if (!ready || busy || text.trim() === "") return;
    following.current = true;
    void send(text);
    edit("");
  };

  const edit = (next: string) => {
    setText(next);
    setMarked(0);
  };

  /** Only fills in the name, so that a command never runs by accident. */
  const complete = ({ name, input }: Command) => {
    edit(`/${name}${input ? " " : ""}`);
    field.current?.focus();
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.nativeEvent.isComposing) return;
    const command = matches[marked];
    if (command) {
      const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
      const typed = text === `/${command.name}`;
      if (step) setMarked((marked + step + matches.length) % matches.length);
      else if (event.key === "Escape") setMarked(-1);
      else if ((event.key === "Tab" || event.key === "Enter") && !event.shiftKey && !typed) {
        complete(command);
      } else if (event.key !== "Enter" || event.shiftKey) return;
      else submit();
      event.preventDefault();
      return;
    }
    if (event.key !== "Enter" || event.shiftKey) return;
    event.preventDefault();
    submit();
  };

  return (
    <div className="chat" hidden={hidden}>
      <div className="conversation">
      <div
        className="messages"
        ref={log}
        role="log"
        aria-label="Conversation"
        aria-busy={busy}
        tabIndex={0}
        onScroll={({ currentTarget: { scrollHeight, scrollTop, clientHeight } }) => {
          // A hidden log has no size and says nothing about the position.
          if (clientHeight > 0) following.current = scrollHeight - scrollTop - clientHeight < 40;
        }}
      >
        {items.length === 0 && (
          <p className="origin">
            {ready
              ? "Describe a change or ask about the code."
              : "Start the agent to chat about this project."}
          </p>
        )}
        {items.map((item, index) => (
          // Items are only added at the end, so the position identifies them.
          <Message key={index} item={item} />
        ))}
        {busy && (
          <p className="origin">{permissions.length > 0 ? "Waiting for your decision" : "Working…"}</p>
        )}
      </div>
      {permissions[0] && (
        <Approval key={permissions[0].id} permission={permissions[0]} onDecide={decide} />
      )}
      <form
        className="composer"
        onSubmit={(event) => {
          event.preventDefault();
          submit();
        }}
      >
        {matches.length > 0 && (
          <ul className="matches" id="commands" role="listbox" aria-label="Commands">
            {matches.map((command, index) => (
              <li
                key={command.name}
                id={`command-${command.name}`}
                className="g-files__option command"
                role="option"
                aria-selected={index === marked}
                ref={index === marked ? (item) => item?.scrollIntoView?.({ block: "nearest" }) : null}
                // Keeps the focus in the message.
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => complete(command)}
              >
                <span className="command-name">
                  /{command.name} {command.input?.hint}
                </span>
                <span className="origin">{command.description}</span>
              </li>
            ))}
          </ul>
        )}
        <textarea
          ref={field}
          aria-autocomplete="list"
          aria-controls={matches.length > 0 ? "commands" : undefined}
          aria-activedescendant={matches[marked] && `command-${matches[marked].name}`}
          className="g-input g-textarea"
          aria-label="Message"
          placeholder={`Message (Enter sends, Shift+Enter starts a new line${commands.length > 0 ? ", / shows the commands" : ""})`}
          rows={Math.min(10, Math.max(3, text.split("\n").length))}
          value={text}
          onChange={(event) => edit(event.target.value)}
          onKeyDown={onKeyDown}
        />
        <div className="row">
          {ready && (
            <label className="row mode">
              Mode
              <select
                className="g-select"
                value={status.modes.currentModeId}
                disabled={busy}
                onChange={(event) => void changeMode(event.target.value)}
              >
                {status.modes.availableModes.map((mode) => (
                  <option key={mode.id} value={mode.id} title={mode.description}>
                    {mode.name}
                  </option>
                ))}
              </select>
            </label>
          )}
          {busy ? (
            <Button className="send" onClick={cancel}>
              Stop
            </Button>
          ) : (
            <Button type="submit" variant="primary" className="send" disabled={!ready || text.trim() === ""}>
              Send
            </Button>
          )}
        </div>
      </form>
      </div>
      <SidePanel agent={agent} project={project} />
    </div>
  );
}
