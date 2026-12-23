// The side panel. The files in the chat: the model sees their full text and
// edits those that are not read-only. Below them the last change, to undo it,
// and the stored chats of the project. It collapses to a narrow bar.
import { useEffect, useMemo, useState } from "react";
import type { Agent } from "./agent";
import { chooseFiles, confirmDelete, projectFiles, type ChatFile } from "./api";
import { visible } from "./chat";
import { Button, PanelIcon } from "./ui";

/** Most matches shown at once. */
const MAX_MATCHES = 50;

const number = new Intl.NumberFormat("en");

function split(path: string): [folder: string, name: string] {
  const end = path.lastIndexOf("/") + 1;
  return [path.slice(0, end), path.slice(end)];
}

/** The paths that contain all words, those with a match in the name first. */
export function search(paths: string[], query: string): string[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const matches = paths.filter((path) => {
    const text = path.toLowerCase();
    return words.every((word) => text.includes(word));
  });
  if (words.length === 0) return matches;
  const inName = (path: string) => {
    const name = split(path)[1].toLowerCase();
    return words.some((word) => name.includes(word));
  };
  return [...matches.filter(inName), ...matches.filter((path) => !inName(path))];
}

function Path({ path }: { path: string }) {
  const [folder, name] = split(path);
  return (
    <>
      <span className="g-files__name">{visible(name)}</span>
      {folder && <span className="g-files__path">{visible(folder)}</span>}
    </>
  );
}

function Picker({ agent, project, onDone }: { agent: Agent; project: string; onDone: () => void }) {
  const { files, addFiles, busy } = agent;
  const [paths, setPaths] = useState<string[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");

  useEffect(() => {
    let current = true;
    projectFiles().then(
      (paths) => current && setPaths(paths),
      (reason) => current && setError(String(reason)),
    );
    return () => {
      current = false;
    };
  }, []);

  const matches = useMemo(() => {
    const taken = new Set(files.map(({ path }) => path));
    return search(paths ?? [], query).filter((path) => !taken.has(path));
  }, [paths, query, files]);
  const first = matches[0];

  return (
    <div className="picker">
      <div className="g-field">
        <label htmlFor="file-search">Project files</label>
        <input
          id="file-search"
          type="search"
          className="g-input"
          placeholder="Part of the path"
          autoFocus
          spellCheck={false}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Escape") onDone();
            if (event.key !== "Enter" || query.trim() === "" || !first || busy) return;
            void addFiles([first], false);
            setQuery("");
          }}
        />
        <span className={error ? "g-error" : "g-hint"} role="status">
          {error ??
            (paths === null
              ? "Loading…"
              : matches.length === 0
                ? "No matching file."
                : matches.length > MAX_MATCHES
                  ? `First ${MAX_MATCHES} of ${number.format(matches.length)} files. Enter adds the first match.`
                  : "Enter adds the first match.")}
        </span>
      </div>
      <ul className="matches" aria-label="Matching files">
        {matches.slice(0, MAX_MATCHES).map((path) => (
          <li key={path}>
            <button
              type="button"
              className="g-files__option"
              aria-label={`Add ${visible(path)}`}
              disabled={busy}
              onClick={() => void addFiles([path], false)}
            >
              <Path path={path} />
            </button>
          </li>
        ))}
      </ul>
      <div className="row">
        <Button
          small
          disabled={busy}
          onClick={async () => {
            const chosen = await chooseFiles(project);
            if (chosen) await addFiles(chosen, false);
          }}
        >
          Browse…
        </Button>
        <Button small variant="ghost" onClick={onDone}>
          Done
        </Button>
      </div>
    </div>
  );
}

function Entry({ file, agent }: { file: ChatFile; agent: Agent }) {
  const { path, readOnly, tokens } = file;
  const shown = visible(path);
  return (
    <li>
      <Path path={path} />
      <div className="g-files__row">
        <span className="g-files__size">
          {tokens === null ? "not readable" : `${number.format(tokens)} tokens`}
        </span>
        <label className="check">
          <input
            type="checkbox"
            className="g-check"
            aria-label={`${shown} is read-only`}
            checked={readOnly}
            disabled={agent.busy}
            onChange={() => void agent.addFiles([path], !readOnly)}
          />
          Read-only
        </label>
        <Button
          small
          variant="ghost"
          aria-label={`Remove ${shown}`}
          disabled={agent.busy}
          onClick={() => void agent.dropFiles([path])}
        >
          Remove
        </Button>
      </div>
    </li>
  );
}

function Files({ agent, project }: { agent: Agent; project: string }) {
  const { status, files, busy } = agent;
  const [picking, setPicking] = useState(false);
  if (status.state !== "ready") return null;
  const total = files.reduce((sum, { tokens }) => sum + (tokens ?? 0), 0);
  return (
    <section>
      <h2>Files in the chat</h2>
      {!status.files ? (
        <p className="origin">
          persuader {status.version} cannot manage them here. Install a newer version.
        </p>
      ) : (
        <>
          <p className="origin">
            {files.length === 0
              ? "None yet. The model edits best what it sees in full."
              : `About ${number.format(total)} tokens per request.`}
            {busy && " They can be changed after this answer."}
          </p>
          {files.length > 0 && (
            <ul className="g-files">
              {files.map((file) => (
                <Entry key={file.path} file={file} agent={agent} />
              ))}
            </ul>
          )}
          {picking ? (
            <Picker agent={agent} project={project} onDone={() => setPicking(false)} />
          ) : (
            <Button small onClick={() => setPicking(true)}>
              Add files
            </Button>
          )}
        </>
      )}
    </section>
  );
}

function LastChange({ agent }: { agent: Agent }) {
  const { change, undo, busy } = agent;
  if (!change) return null;
  return (
    <section>
      <h2>Last change</h2>
      {change.commit && <p className="origin">{visible(change.commit.message)}</p>}
      <ul className="g-files">
        {change.files.map((path) => (
          <li key={path}>
            <Path path={path} />
          </li>
        ))}
      </ul>
      <Button
        small
        disabled={busy}
        title="Restores the files and removes the commit"
        onClick={() => void undo(change)}
      >
        Undo change
      </Button>
      {busy && <p className="origin">It can be undone after this answer.</p>}
    </section>
  );
}

/** Chats shown until "Show all". */
const RECENT_CHATS = 5;

const dates = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" });

function Chats({ agent, project }: { agent: Agent; project: string }) {
  const { status, chats, busy, start, newChat, deleteChat, items } = agent;
  const [all, setAll] = useState(false);
  if (status.state !== "ready" || !status.sessions) return null;
  const earlier = chats.filter(({ sessionId }) => sessionId !== status.sessionId);
  const shown = all ? earlier : earlier.slice(0, RECENT_CHATS);
  return (
    <section>
      <h2>Chats</h2>
      <p className="origin">
        {earlier.length === 0 ? "Earlier chats of this project appear here." : "Open one to continue it."}
        {busy && " That is possible after this answer."}
      </p>
      {shown.length > 0 && (
        <ul className="g-files">
          {shown.map(({ sessionId, title, updatedAt }) => {
            const name = visible(title ?? "Untitled chat");
            return (
              <li key={sessionId} className="earlier">
                <button
                  type="button"
                  className="g-files__option"
                  disabled={busy}
                  onClick={() => void start(project, sessionId)}
                >
                  <span className="g-files__name">{name}</span>
                  {updatedAt && (
                    <span className="g-files__path">{dates.format(new Date(updatedAt))}</span>
                  )}
                </button>
                <Button
                  small
                  variant="ghost"
                  aria-label={`Delete chat ${name}`}
                  disabled={busy}
                  onClick={async () => {
                    if (await confirmDelete(name)) await deleteChat(project, sessionId);
                  }}
                >
                  Delete
                </Button>
              </li>
            );
          })}
        </ul>
      )}
      <div className="row">
        <Button small disabled={busy || items.length === 0} onClick={() => void newChat(project)}>
          New chat
        </Button>
        {earlier.length > RECENT_CHATS && (
          <Button small variant="ghost" onClick={() => setAll(!all)}>
            {all ? "Show fewer" : `Show all ${earlier.length}`}
          </Button>
        )}
      </div>
    </section>
  );
}

const COLLAPSED_KEY = "persuader.side-panel-collapsed";

export function SidePanel({ agent, project }: { agent: Agent; project: string }) {
  const [collapsed, setCollapsed] = useState(() => localStorage.getItem(COLLAPSED_KEY) !== null);
  if (agent.status.state !== "ready") return null;

  const toggle = () => {
    if (collapsed) localStorage.removeItem(COLLAPSED_KEY);
    else localStorage.setItem(COLLAPSED_KEY, "true");
    setCollapsed(!collapsed);
  };

  return (
    <aside className={collapsed ? "side side--collapsed" : "side"} aria-label="Project">
      <div className="side-head">
        {!collapsed && <span>Project</span>}
        <Button
          small
          variant="ghost"
          className="side-toggle"
          aria-label="Side panel"
          aria-expanded={!collapsed}
          aria-controls="side-body"
          title={collapsed ? "Expand side panel" : "Collapse side panel"}
          onClick={toggle}
        >
          <PanelIcon collapsed={collapsed} />
        </Button>
      </div>
      {/* Only hidden, so that an open file search keeps its text. */}
      <div className="side-body" id="side-body" hidden={collapsed}>
        <Files agent={agent} project={project} />
        <LastChange agent={agent} />
        <Chats agent={agent} project={project} />
      </div>
    </aside>
  );
}
