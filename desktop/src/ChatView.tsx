import {
  Approval,
  Badge,
  Button,
  CodeBlock,
  Diff,
  Disclosure,
  ForgeSymbol,
  Message as MessageFrame,
  Notice,
  Panel,
  Select,
  Textarea,
  Thinking,
  TodoList,
  type BadgeProps,
} from "@uxmichael/glut";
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
import { openLink, reviewMessage, type ApprovalRules, type Command, type Permission } from "./api";
import { visible, visibleFile, type Item, type ToolItem } from "./chat";
import { isObject, type Json } from "./config";
import { ModelPicker, type LibraryState } from "./library";
import { ReviewContext, ReviewedDiff, ReviewSummary, useReview } from "./review";
import { AnswerUsage, SessionUsage } from "./usage";
import { SidePanel, type ShowChat } from "./SidePanel";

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

const TOOL_TONE: Record<string, BadgeProps["tone"]> = {
  pending: "info",
  in_progress: "info",
  completed: "ok",
  failed: "danger",
};

/** Arguments as text; see `visible` for why some characters are escaped. */
const showInput = (input: Json) =>
  visible(typeof input === "string" ? input : JSON.stringify(input, null, 2));

function ToolCall({ item }: { item: ToolItem }) {
  const { title, status, input, output, diffs } = item;
  // A failed edit did not change the file.
  if (diffs.length > 0 && status !== "failed") {
    return diffs.map((diff) => <ReviewedDiff key={diff.path} title={visible(title)} diff={diff} />);
  }
  const state = <Badge tone={TOOL_TONE[status]}>{TOOL_STATUS[status] ?? status}</Badge>;
  const hasInput = input !== undefined && input !== null;
  if (!hasInput && output === "") {
    return (
      <p>
        {visible(title)} {state}
      </p>
    );
  }
  return (
    <Disclosure
      className="tool"
      summary={
        <>
          {visible(title)} {state}
        </>
      }
    >
      {hasInput && (
        <>
          <h4>Arguments</h4>
          <CodeBlock wrap>{showInput(input)}</CodeBlock>
        </>
      )}
      {output !== "" && (
        <>
          <h4>Output</h4>
          <CodeBlock wrap>{output}</CodeBlock>
        </>
      )}
    </Disclosure>
  );
}

/** Memoized, so a growing answer does not render the older ones again. */
const Message = memo(function Message({ item }: { item: Item }) {
  switch (item.kind) {
    case "user":
      return (
        <MessageFrame own aria-label="You">
          {item.text}
        </MessageFrame>
      );
    case "agent":
      return (
        <MessageFrame aria-label="persuader">
          <Markdown remarkPlugins={plugins} components={components}>
            {item.text}
          </Markdown>
        </MessageFrame>
      );
    case "thought":
      return (
        <Disclosure className="thought" summary="Thoughts">
          {item.text}
        </Disclosure>
      );
    case "tool":
      return <ToolCall item={item} />;
    case "note":
      return <p className={item.error ? "note error" : "note"}>{item.text}</p>;
    case "usage":
      return <AnswerUsage usage={item.usage} />;
  }
});

const KINDS: Record<string, { label: string; tone: BadgeProps["tone"] }> = {
  edit: { label: "Edit", tone: "info" },
  execute: { label: "Command", tone: "warn" },
  fetch: { label: "Web", tone: "info" },
  read: { label: "Private file", tone: "warn" },
};

/** The command, if that is all the agent wants to run. */
function commandOf({ kind, input }: Permission): string | null {
  if (kind !== "execute" || !isObject(input) || typeof input.command !== "string") return null;
  // The definition of an MCP server has a command, too, but also arguments.
  return Object.keys(input).every((key) => key === "command" || key === "timeout") ? input.command : null;
}

/** Shows what the agent wants to do in the way that suits it, and asks. */
function Question(props: {
  permission: Permission;
  onDecide: Agent["decide"];
  onAddRule: (rule: ApprovalRules) => void;
}) {
  const { permission, onDecide, onAddRule } = props;
  const { title, input, options, content, rule } = permission;
  const kind = KINDS[permission.kind ?? ""];
  const reject = options.filter((option) => option.kind.startsWith("reject"));
  const allow = options.filter((option) => option.kind.startsWith("allow"));
  const always = allow.find((option) => option.kind === "allow_always");
  // Asked by persuader itself, about an MCP server or an extension of the project.
  const lasting = options.some((option) => option.kind === "reject_always");
  // The first line is the question, the others say what it is about.
  const [question = "", ...about] = title.split("\n");
  const diffs = (content ?? []).filter((part) => part.type === "diff");
  const command = commandOf(permission);
  return (
    <Approval
      className="approval"
      label="Approval needed"
      title={command === null ? visible(question) : "Run this command?"}
      kind={lasting ? "New" : (kind?.label ?? "Tool")}
      tone={kind?.tone}
      note={
        always &&
        (lasting
          ? `“${always.name}” also holds for later chats, until something about it changes.`
          : diffs.length > 0
          ? `“${always.name}” covers every later edit by a tool until the agent stops, except of private files and of files that steer the agent.`
          : `“${always.name}” covers every later “${visible(title)}”, with any arguments, until the agent stops.`)
      }
      actions={[
        ...allow.map(({ optionId, name }) => ({ id: optionId, label: name })),
        ...(reject.length > 0
          ? reject.map(({ optionId, name }) => ({ id: optionId, label: name }))
          : [{ id: "", label: "Reject" }]),
      ]}
      onDecide={(id) =>
        void onDecide(permission, options.find(({ optionId }) => optionId === id) ?? null)
      }
      more={
        rule && (
          <Button
            variant="ghost"
            title="Opens the settings with a rule that allows this from the next start of the agent on"
            onClick={() => onAddRule(rule)}
          >
            Add a rule…
          </Button>
        )
      }
    >
      {diffs.length > 0 ? (
        diffs.map(({ path, oldText, newText }) => (
          <Diff
            key={path}
            title={visible(title)}
            path={path}
            oldText={oldText == null ? oldText : visibleFile(oldText)}
            newText={visibleFile(newText)}
          />
        ))
      ) : about.length > 0 ? (
        <CodeBlock wrap tabIndex={0} aria-label="Details">
          {visibleFile(about.join("\n"))}
        </CodeBlock>
      ) : command !== null ? (
        <CodeBlock wrap tabIndex={0} aria-label="Command">
          {visible(command)}
        </CodeBlock>
      ) : (
        input !== null &&
        input !== undefined && (
          <CodeBlock wrap tabIndex={0} aria-label="Arguments">
            {showInput(input)}
          </CodeBlock>
        )
      )}
    </Approval>
  );
}

/** The commands that complete `text`, as long as only a name is typed. */
const completions = (commands: Command[], text: string) =>
  /^\/\S*$/.test(text) ? commands.filter(({ name }) => name.startsWith(text.slice(1))) : [];

const TODO_STATUS = { pending: "pending", in_progress: "active", completed: "done" } as const;

export function ChatView(props: {
  agent: Agent;
  library: LibraryState;
  /** The folder the agent works in. */
  project: string;
  /** What the task is about, offered as the first message; null for a chat without a task. */
  prompt: string | null;
  onBegin: () => void;
  hidden: boolean;
  openElsewhere: ShowChat;
  /** Offers a rule for a question to the user, in the settings. */
  onAddRule: (rule: ApprovalRules) => void;
}) {
  const { agent, library, project, prompt, hidden, openElsewhere, onAddRule } = props;
  // Other tasks have a list, too.
  const list = `commands-${agent.task}`;
  const optionId = (name: string) => `${list}-${name}`;
  const { status, items, busy, permissions, decide, send, cancel, commands } = agent;
  const { changeMode, changeModel, changeProfile } = agent;
  const [text, setText] = useState("");
  // The marked command; -1 when Escape closed the list.
  const [marked, setMarked] = useState(0);
  const field = useRef<HTMLTextAreaElement>(null);
  const log = useRef<HTMLDivElement>(null);
  const review = useReview();
  const { clear } = review;
  // The comments are about changes of the chat that was open.
  const empty = items.length === 0;
  useEffect(() => {
    if (empty) clear();
  }, [empty, clear]);
  const composing = useRef(false);
  // Follows the answer until the user scrolls up to read.
  const following = useRef(true);
  const ready = status.state === "ready";
  // Offered only when the config has agent profiles.
  const profiles = ready ? status.options.find(({ id }) => id === "profile") : undefined;
  const matches = marked < 0 ? [] : completions(commands, text);

  useLayoutEffect(() => {
    if (following.current && log.current) log.current.scrollTop = log.current.scrollHeight;
  }, [items, hidden]);

  const isCommand = text.trim().startsWith("/");
  // A command would be plain text among comments, so these wait.
  const comments = isCommand ? [] : review.drafts;
  const nothing = text.trim() === "" && comments.length === 0;

  const submit = async () => {
    if (!ready || busy || nothing || composing.current) return;
    following.current = true;
    if (comments.length === 0) {
      void send(text);
      edit("");
      return;
    }
    composing.current = true;
    try {
      const message = await reviewMessage(
        project,
        comments.map(({ path, line, removed, code, text }) => ({ path, line, removed, code, text })),
        text,
      );
      review.clear();
      edit("");
      void send(message);
    } finally {
      composing.current = false;
    }
  };

  // Without this, an agent that stopped early looks like one that hangs.
  const open = agent.todos.filter(({ status }) => status !== "completed").length;
  const goOn = () => {
    following.current = true;
    void send("Continue with the open steps.");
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
      else void submit();
      event.preventDefault();
      return;
    }
    if (event.key !== "Enter" || event.shiftKey) return;
    event.preventDefault();
    void submit();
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
        {items.length === 0 && prompt !== null && (
          <Panel
            small
            title="Task"
            subtitle={
              agent.chats.length > 0
                ? "It has earlier chats: open one under “Chats” to go on there."
                : "Start it, or write to the agent first."
            }
          >
            <p className="task-prompt">{visibleFile(prompt)}</p>
            <Button variant="primary" disabled={busy || status.state === "starting"} onClick={props.onBegin}>
              {status.state === "starting" ? "Starting the agent" : "Start implementation"}
            </Button>
          </Panel>
        )}
        {items.length === 0 && prompt === null && (
          <p className="origin">
            {ready
              ? "Describe a change or ask about the code."
              : "Start the agent to chat about this project."}
          </p>
        )}
        <ReviewContext value={review}>
          {items.map((item, index) => (
            // Items are only added at the end, so the position identifies them.
            <Message key={index} item={item} />
          ))}
        </ReviewContext>
        {busy &&
          (permissions.length > 0 ? (
            <p className="origin">Waiting for your decision</p>
          ) : (
            <Thinking symbol={<ForgeSymbol />} />
          ))}
      </div>
      {permissions[0] && (
        <Question
          key={permissions[0].id}
          permission={permissions[0]}
          onDecide={decide}
          onAddRule={onAddRule}
        />
      )}
      {agent.todos.length > 0 && (
        <div className="todos">
          <TodoList
            title="Steps"
            items={agent.todos.map(({ content, status }) => ({
              text: visible(content),
              status: TODO_STATUS[status] ?? "pending",
            }))}
          />
          {ready && !busy && open > 0 && (
            <Notice kind="warn" title={`The agent has stopped with ${open} ${open === 1 ? "step" : "steps"} open.`}>
              <Button small onClick={goOn}>
                Continue
              </Button>
            </Notice>
          )}
        </div>
      )}
      <form
        className="composer"
        onSubmit={(event) => {
          event.preventDefault();
          void submit();
        }}
      >
        {matches.length > 0 && (
          <ul className="matches" id={list} role="listbox" aria-label="Commands">
            {matches.map((command, index) => (
              <li
                key={command.name}
                id={optionId(command.name)}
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
        <ReviewSummary review={review} />
        <Textarea
          ref={field}
          aria-autocomplete="list"
          aria-controls={matches.length > 0 ? list : undefined}
          aria-activedescendant={matches[marked] && optionId(matches[marked].name)}
          aria-label="Message"
          placeholder={`Message (Enter sends, Shift+Enter starts a new line${commands.length > 0 ? ", / shows the commands" : ""})`}
          rows={Math.min(10, Math.max(3, text.split("\n").length))}
          value={text}
          onChange={(event) => edit(event.target.value)}
          onKeyDown={onKeyDown}
        />
        <div className="row">
          {ready && profiles?.options && (
            <label className="row mode">
              Profile
              <Select
                value={String(profiles.currentValue)}
                title={profiles.options.find(({ value }) => value === profiles.currentValue)?.description}
                disabled={busy}
                onChange={(event) => void changeProfile(event.target.value)}
              >
                {profiles.options.map(({ value, name, description }) => (
                  <option key={value} value={value} title={description}>
                    {name}
                  </option>
                ))}
              </Select>
            </label>
          )}
          {ready && (
            <label className="row mode">
              Mode
              <Select
                value={status.modes.currentModeId}
                disabled={busy}
                onChange={(event) => void changeMode(event.target.value)}
              >
                {status.modes.availableModes.map((mode) => (
                  <option key={mode.id} value={mode.id} title={mode.description}>
                    {mode.name}
                  </option>
                ))}
              </Select>
            </label>
          )}
          {ready && status.model !== null && (
            <ModelPicker
              library={library}
              value={status.model}
              disabled={busy}
              onChange={(model) => void changeModel(model)}
            />
          )}
          {busy ? (
            <Button className="send" onClick={cancel}>
              Stop
            </Button>
          ) : (
            <Button type="submit" variant="primary" className="send" disabled={!ready || nothing}>
              Send
            </Button>
          )}
        </div>
        {ready && <SessionUsage usage={agent.usage} context={agent.context} />}
      </form>
      </div>
      <SidePanel agent={agent} project={project} openElsewhere={openElsewhere} />
    </div>
  );
}
