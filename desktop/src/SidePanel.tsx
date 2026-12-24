// The side panel with a tab for each topic. Files: what is in the chat; the model
// sees the full text and edits what is not read-only. Changes: the last one, to
// undo it. Chats: the stored ones of the project. It collapses to a narrow bar.
import {
  Button,
  Checkbox,
  Field,
  FileActions,
  FileList,
  FileName,
  FileOption,
  Input,
  SidePanel as Panel,
  splitPath,
  TabPanel,
  Tabs,
  type TabItem,
} from "@uxmichael/glut";
import { useEffect, useMemo, useState } from "react";
import type { Agent } from "./agent";
import { chooseFiles, confirmDelete, projectFiles, type ChatFile } from "./api";
import { visible } from "./chat";
import { formatDate, formatNumber, useTexts } from "./i18n";
import { useSettings } from "./settings";

/** Most matches shown at once. */
const MAX_MATCHES = 50;

/** The paths that contain all words, those with a match in the name first. */
export function search(paths: string[], query: string): string[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const matches = paths.filter((path) => {
    const text = path.toLowerCase();
    return words.every((word) => text.includes(word));
  });
  if (words.length === 0) return matches;
  const inName = (path: string) => {
    const name = splitPath(path)[1].toLowerCase();
    return words.some((word) => name.includes(word));
  };
  return [...matches.filter(inName), ...matches.filter((path) => !inName(path))];
}

function Path({ path }: { path: string }) {
  const [folder, name] = splitPath(path);
  return <FileName name={visible(name)} detail={visible(folder)} />;
}

function Picker({ agent, project, onDone }: { agent: Agent; project: string; onDone: () => void }) {
  const t = useTexts();
  const { task, files, addFiles, busy } = agent;
  const [paths, setPaths] = useState<string[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");

  useEffect(() => {
    let current = true;
    projectFiles(task).then(
      (paths) => current && setPaths(paths),
      (reason) => current && setError(String(reason)),
    );
    return () => {
      current = false;
    };
  }, [task]);

  const matches = useMemo(() => {
    const taken = new Set(files.map(({ path }) => path));
    return search(paths ?? [], query).filter((path) => !taken.has(path));
  }, [paths, query, files]);
  const first = matches[0];

  return (
    <div className="picker">
      <Field
        label={t("sidebar:picker.label")}
        live
        error={error}
        hint={
          paths === null
            ? t("loading")
            : matches.length === 0
              ? t("sidebar:picker.noMatch")
              : matches.length > MAX_MATCHES
                ? t("sidebar:picker.limited", { shown: MAX_MATCHES, total: formatNumber(matches.length) })
                : t("sidebar:picker.enter")
        }
      >
        {(control) => (
          <Input
            {...control}
            type="search"
            placeholder={t("sidebar:picker.placeholder")}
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
        )}
      </Field>
      <ul className="matches" aria-label={t("sidebar:picker.matches")}>
        {matches.slice(0, MAX_MATCHES).map((path) => (
          <li key={path}>
            <FileOption
              aria-label={t("sidebar:picker.addNamed", { name: visible(path) })}
              disabled={busy}
              onClick={() => void addFiles([path], false)}
            >
              <Path path={path} />
            </FileOption>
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
          {t("sidebar:picker.browse")}
        </Button>
        <Button small variant="ghost" onClick={onDone}>
          {t("done")}
        </Button>
      </div>
    </div>
  );
}

function Entry({ file, agent }: { file: ChatFile; agent: Agent }) {
  const t = useTexts();
  const { path, readOnly, tokens } = file;
  const shown = visible(path);
  return (
    <li>
      <Path path={path} />
      <FileActions size={tokens === null ? t("sidebar:files.notReadable") : t("sidebar:files.tokens", { tokens: formatNumber(tokens) })}>
        <Checkbox
          aria-label={t("sidebar:files.readOnlyNamed", { name: shown })}
          checked={readOnly}
          disabled={agent.busy}
          onChange={() => void agent.addFiles([path], !readOnly)}
        >
          {t("sidebar:files.readOnly")}
        </Checkbox>
        <Button
          small
          variant="ghost"
          aria-label={t("removeNamed", { name: shown })}
          disabled={agent.busy}
          onClick={() => void agent.dropFiles([path])}
        >
          {t("remove")}
        </Button>
      </FileActions>
    </li>
  );
}

function Files({ agent, project }: { agent: Agent; project: string }) {
  const t = useTexts();
  const { status, files, busy } = agent;
  const [picking, setPicking] = useState(false);
  if (status.state !== "ready") return null;
  const total = files.reduce((sum, { tokens }) => sum + (tokens ?? 0), 0);
  return (
    <section>
      {!status.files ? (
        <p className="origin">
          {t("sidebar:files.tooOld", { version: status.version })}
        </p>
      ) : (
        <>
          <p className="origin">
            {files.length === 0
              ? t("sidebar:files.empty")
              : t("sidebar:files.total", { tokens: formatNumber(total) })}
            {busy && ` ${t("sidebar:files.busy")}`}
          </p>
          {files.length > 0 && (
            <FileList>
              {files.map((file) => (
                <Entry key={file.path} file={file} agent={agent} />
              ))}
            </FileList>
          )}
          {picking ? (
            <Picker agent={agent} project={project} onDone={() => setPicking(false)} />
          ) : (
            <Button small onClick={() => setPicking(true)}>
              {t("sidebar:files.add")}
            </Button>
          )}
        </>
      )}
    </section>
  );
}

function LastChange({ agent }: { agent: Agent }) {
  const t = useTexts();
  const { change, undo, busy } = agent;
  if (!change) return <p className="origin">{t("sidebar:changes.empty")}</p>;
  return (
    <section>
      <p className="origin">
        {t("sidebar:changes.last", { count: change.files.length })}
      </p>
      {change.commit && <p className="commit">{visible(change.commit.message)}</p>}
      <FileList>
        {change.files.map((path) => (
          <li key={path}>
            <Path path={path} />
          </li>
        ))}
      </FileList>
      <Button
        small
        disabled={busy}
        title={t("sidebar:changes.undoHint")}
        onClick={() => void undo(change)}
      >
        {t("sidebar:changes.undo")}
      </Button>
      {busy && <p className="origin">{t("sidebar:changes.busy")}</p>}
    </section>
  );
}

/** The stored chats without the one that is open. */
const earlierChats = ({ status, chats }: Agent) =>
  chats.filter(({ sessionId }) => status.state !== "ready" || sessionId !== status.sessionId);

/** Chats shown until "Show all". */
const RECENT_CHATS = 10;

/** Shows the task that has a chat open, if another one does. */
export type ShowChat = (session: string) => (() => void) | undefined;

function Chats(props: { agent: Agent; project: string; openElsewhere: ShowChat }) {
  const t = useTexts();
  const { agent, project, openElsewhere } = props;
  const { status, busy, start, newChat, deleteChat, items } = agent;
  const [all, setAll] = useState(false);
  if (status.state !== "ready" || !status.sessions) return null;
  const earlier = earlierChats(agent);
  const shown = all ? earlier : earlier.slice(0, RECENT_CHATS);
  return (
    <section>
      <p className="origin">
        {earlier.length === 0 ? t("sidebar:chats.empty") : t("sidebar:chats.open")}
        {busy && ` ${t("sidebar:chats.busy")}`}
      </p>
      {shown.length > 0 && (
        <FileList>
          {shown.map(({ sessionId, title, updatedAt }) => {
            const name = visible(title ?? t("sidebar:chats.untitled"));
            // Two agents would write over each other's part of the chat.
            const show = openElsewhere(sessionId);
            if (show) {
              return (
                <li key={sessionId} className="earlier">
                  <FileOption onClick={show}>
                    <FileName name={name} detail={t("sidebar:chats.elsewhere")} />
                  </FileOption>
                </li>
              );
            }
            return (
              <li key={sessionId} className="earlier">
                <FileOption disabled={busy} onClick={() => void start(project, sessionId)}>
                  <FileName name={name} detail={updatedAt && formatDate(new Date(updatedAt), { dateStyle: "medium", timeStyle: "short" })} />
                </FileOption>
                <Button
                  small
                  variant="ghost"
                  aria-label={t("sidebar:chats.delete", { name })}
                  disabled={busy}
                  onClick={async () => {
                    if (await confirmDelete(name)) await deleteChat(project, sessionId);
                  }}
                >
                  {t("delete")}
                </Button>
              </li>
            );
          })}
        </FileList>
      )}
      <div className="row">
        <Button small disabled={busy || items.length === 0} onClick={() => void newChat(project)}>
          {t("sidebar:chats.new")}
        </Button>
        {earlier.length > RECENT_CHATS && (
          <Button small variant="ghost" onClick={() => setAll(!all)}>
            {all ? t("sidebar:chats.fewer") : t("sidebar:chats.all", { total: earlier.length })}
          </Button>
        )}
      </div>
    </section>
  );
}

type Tab = "files" | "changes" | "chats";

export function SidePanel(props: { agent: Agent; project: string; openElsewhere: ShowChat }) {
  const t = useTexts();
  const { agent, project, openElsewhere } = props;
  const tabsId = `project-${agent.task}`;
  const { settings, change } = useSettings();
  const collapsed = settings.sidePanelCollapsed;
  const [chosen, setChosen] = useState<Tab>("files");
  const { status } = agent;
  if (status.state !== "ready") return null;

  // An older persuader does not know the changes and chats.
  const tabs: TabItem<Tab>[] = [
    { value: "files", label: t("sidebar:tab.files"), count: agent.files.length },
    ...(status.undo
      ? [{ value: "changes" as const, label: t("sidebar:tab.changes"), count: agent.change?.files.length }]
      : []),
    ...(status.sessions
      ? [{ value: "chats" as const, label: t("sidebar:tab.chats"), count: earlierChats(agent).length }]
      : []),
  ];
  const tab = tabs.some(({ value }) => value === chosen) ? chosen : "files";

  return (
    <Panel
      title={t("sidebar:title")}
      collapsed={collapsed}
      onToggle={() => void change({ kind: "collapseSidePanel", on: !collapsed })}
      toolbar={<Tabs id={tabsId} label={t("sidebar:title")} items={tabs} value={tab} onChange={setChosen} />}
    >
      <TabPanel tabs={tabsId} value="files" current={tab}>
        <Files agent={agent} project={project} />
      </TabPanel>
      {status.undo && (
        <TabPanel tabs={tabsId} value="changes" current={tab}>
          <LastChange agent={agent} />
        </TabPanel>
      )}
      {status.sessions && (
        <TabPanel tabs={tabsId} value="chats" current={tab}>
          <Chats agent={agent} project={project} openElsewhere={openElsewhere} />
        </TabPanel>
      )}
    </Panel>
  );
}
