import { memo, useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import Markdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import type { Agent } from "./agent";
import { openLink, type Permission } from "./api";
import { visible, type Item, type ToolItem } from "./chat";
import type { Json } from "./config";
import { DiffView } from "./DiffView";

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

/** Arguments as text; see `visible` for why some characters are escaped. */
const showInput = (input: Json) =>
  visible(typeof input === "string" ? input : JSON.stringify(input, null, 2));

function ToolCall({ item }: { item: ToolItem }) {
  const { title, status, input, output, diffs } = item;
  if (diffs.length > 0) {
    return diffs.map((file) => <DiffView key={file.path} title={visible(title)} file={file} />);
  }
  const state = (
    <span className={status === "failed" ? "error" : "origin"}>{TOOL_STATUS[status] ?? status}</span>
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
    <details className="tool">
      <summary>
        {visible(title)} {state}
      </summary>
      {hasInput && (
        <>
          <h4>Arguments</h4>
          <pre>{showInput(input)}</pre>
        </>
      )}
      {output !== "" && (
        <>
          <h4>Output</h4>
          <pre>{output}</pre>
        </>
      )}
    </details>
  );
}

/** Memoized, so a growing answer does not render the older ones again. */
const Message = memo(function Message({ item }: { item: Item }) {
  switch (item.kind) {
    case "user":
      return (
        <article className="message user" aria-label="You">
          {item.text}
        </article>
      );
    case "agent":
      return (
        <article className="message" aria-label="persuader">
          <Markdown remarkPlugins={plugins} components={components}>
            {item.text}
          </Markdown>
        </article>
      );
    case "thought":
      return (
        <details className="thought">
          <summary>Thoughts</summary>
          {item.text}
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
        <h3>{visible(title)}</h3>
      </div>
      {input !== null && (
        <pre tabIndex={0} aria-label="Arguments">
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
          <button type="button" key={option.optionId} disabled={!armed} onClick={() => void onDecide(permission, option)}>
            {option.name}
          </button>
        ))}
        <button type="button" disabled={!armed} onClick={() => void onDecide(permission, reject)}>
          {reject?.name ?? "Reject"}
        </button>
      </div>
    </section>
  );
}

export function ChatView({ agent, hidden }: { agent: Agent; hidden: boolean }) {
  const { status, items, busy, permissions, decide, send, cancel, changeMode } = agent;
  const [text, setText] = useState("");
  const log = useRef<HTMLDivElement>(null);
  // Follows the answer until the user scrolls up to read.
  const following = useRef(true);
  const ready = status.state === "ready";

  useLayoutEffect(() => {
    if (following.current && log.current) log.current.scrollTop = log.current.scrollHeight;
  }, [items, hidden]);

  const submit = () => {
    if (!ready || busy || text.trim() === "") return;
    following.current = true;
    void send(text);
    setText("");
  };

  return (
    <div className="chat" hidden={hidden}>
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
        <textarea
          aria-label="Message"
          placeholder="Message (Enter sends, Shift+Enter starts a new line)"
          rows={Math.min(10, Math.max(3, text.split("\n").length))}
          value={text}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => {
            if (event.key !== "Enter" || event.shiftKey || event.nativeEvent.isComposing) return;
            event.preventDefault();
            submit();
          }}
        />
        <div className="row">
          {ready && (
            <label className="row">
              Mode
              <select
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
            <button type="button" className="send" onClick={cancel}>
              Stop
            </button>
          ) : (
            <button type="submit" className="primary send" disabled={!ready || text.trim() === ""}>
              Send
            </button>
          )}
        </div>
      </form>
    </div>
  );
}
