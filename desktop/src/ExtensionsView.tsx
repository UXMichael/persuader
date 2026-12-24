// The page "Extensions": what is installed for the user and the open project, and
// the catalog. The rules are in the crate persuader-extensions; installing never
// allows anything, and only what is shown here can be allowed.
import {
  Badge,
  Button,
  CodeBlock,
  Disclosure,
  Entry,
  EntryList,
  Field,
  Input,
  Notice,
  Panel,
  Segment,
} from "@uxmichael/glut";
import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import {
  allowExtension,
  chooseExtension,
  confirmDelete,
  installExtension,
  listExtensions,
  openLink,
  removeExtension,
  turnOffExtension,
  type Extension,
  type ExtensionOverview,
  type ExtensionScope,
} from "./api";
import { visible, visibleFile } from "./chat";

export interface ExtensionsState {
  /** Null until it is read. */
  overview: ExtensionOverview | null;
  error: string | null;
  reload: () => Promise<void>;
  /** Shows what a change returned. */
  show: (overview: ExtensionOverview) => void;
}

/** The extensions of the user and of `project`. */
export function useExtensions(project: string | null, revision: string): ExtensionsState {
  const [overview, setOverview] = useState<ExtensionOverview | null>(null);
  const [error, setError] = useState<string | null>(null);
  // An older answer does not replace a newer one or that of another project.
  const latest = useRef(0);
  const show = useCallback((next: ExtensionOverview) => {
    latest.current += 1;
    setOverview(next);
    setError(null);
  }, []);
  const reload = useCallback(async () => {
    const mine = ++latest.current;
    try {
      const next = await listExtensions(project);
      if (latest.current === mine) show(next);
    } catch (reason) {
      if (latest.current === mine) setError(String(reason));
    }
  }, [project, show]);
  useEffect(() => {
    void reload();
    const refresh = () => void reload();
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [reload, revision]);
  return { overview, error, reload, show };
}

const isOpen = ({ state }: Extension) => state === "new" || state === "changed";

/** How many extensions wait for the user's decision. */
export const waitingCount = ({ overview }: ExtensionsState) =>
  overview?.installed.filter(isOpen).length ?? 0;

/** The agent profiles that allowed extensions bring. */
export const extensionProfiles = ({ overview }: ExtensionsState) =>
  (overview?.installed ?? [])
    .filter(({ state }) => state === "on")
    .flatMap(({ profiles }) => Object.keys(profiles));

const STATES = {
  new: { label: "Not allowed yet", tone: "warn" },
  changed: { label: "Files have changed", tone: "warn" },
  on: { label: "On", tone: "ok" },
  off: { label: "Off", tone: undefined },
} as const;

export function ExtensionsView(props: {
  project: string | null;
  state: ExtensionsState;
  /** The agents that run use the old state. */
  onChanged: (scope: ExtensionScope) => void;
}) {
  const { project, state, onChanged } = props;
  const { overview, error, show } = state;
  const [failure, setFailure] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  /** `affects`: a running agent uses what is changed. */
  const run = async (request: Promise<ExtensionOverview>, affects?: ExtensionScope) => {
    setBusy(true);
    try {
      show(await request);
      setFailure(null);
      if (affects) onChanged(affects);
      return true;
    } catch (reason) {
      setFailure(String(reason));
      // What is shown may be out of date.
      void state.reload();
      return false;
    } finally {
      setBusy(false);
    }
  };

  const installed = overview?.installed ?? [];
  const waiting = installed.filter(isOpen).length;

  return (
    <main className="extensions">
      <h2 className="title-2">Extensions</h2>
      <p className="page-description">
        Packages of tools (MCP servers), skills, commands, agent profiles, prompts and hooks that check tool calls.
        The terminal uses the same ones. Nothing in them works before you allow it, and their tools still ask before they do something.
      </p>
      {error && (
        <Notice kind="danger" title="The extensions could not be read">
          {error}
        </Notice>
      )}
      {failure && (
        <Notice kind="danger" title="That did not work">
          {visible(failure)}
        </Notice>
      )}
      {waiting > 0 && (
        <Notice
          kind="warn"
          title={waiting === 1 ? "An extension waits for your decision" : `${waiting} extensions wait for your decision`}
        >
          Look at what it contains before you allow it. When its files change, you are asked again.
        </Notice>
      )}
      {overview?.problems.map((problem) => (
        <Notice key={problem} kind="warn" title="A folder is left out">
          {visible(problem)}
        </Notice>
      ))}
      <Panel small title="Installed">
        {installed.length === 0 ? (
          <p className="origin">
            {overview ? "Nothing is installed yet. Choose something from the catalog below." : "Loading…"}
          </p>
        ) : (
          <EntryList aria-label="Installed extensions">
            {installed.map((extension) => (
              <Installed
                // Opens the details again when there is something new to decide.
                key={`${extension.dir} ${isOpen(extension) ? extension.fingerprint : ""}`}
                extension={extension}
                disabled={busy}
                onAllow={() =>
                  void run(allowExtension(project, extension.dir, extension.fingerprint), extension.scope)
                }
                onTurnOff={() => void run(turnOffExtension(project, extension.dir), extension.scope)}
                onRemove={async () => {
                  if (!(await confirmDelete(extension.name))) return;
                  const used = extension.state === "on" ? extension.scope : undefined;
                  await run(removeExtension(project, extension.dir), used);
                }}
              />
            ))}
          </EntryList>
        )}
      </Panel>
      <Panel small title="Catalog" subtitle="They come with persuader and are installed for all projects.">
        <EntryList aria-label="Catalog">
          {(overview?.catalog ?? []).map((entry) => (
            <Entry
              key={entry.name}
              title={entry.name}
              meta={entry.version}
              description={entry.requires ? `${entry.description} Needs: ${entry.requires}` : entry.description}
              badges={installed.some(({ name }) => name === entry.name) && <Badge>Installed</Badge>}
              actions={
                !installed.some(({ name }) => name === entry.name) && (
                  <Button
                    small
                    aria-label={`Install ${entry.name}`}
                    disabled={busy}
                    onClick={() => void run(installExtension(project, entry.name, "user"))}
                  >
                    Install
                  </Button>
                )
              }
            />
          ))}
        </EntryList>
      </Panel>
      <InstallForm
        project={project}
        busy={busy}
        onInstall={(source, scope) => run(installExtension(project, source, scope))}
      />
    </main>
  );
}

function Installed(props: {
  extension: Extension;
  disabled: boolean;
  onAllow: () => void;
  onTurnOff: () => void;
  onRemove: () => void;
}) {
  const { extension, disabled } = props;
  const { name, state } = extension;
  const { label, tone } = STATES[state];
  const [open, setOpen] = useState(isOpen(extension));
  return (
    <Entry
      title={name}
      meta={visible(extension.version)}
      badges={
        <>
          <Badge tone={tone}>{label}</Badge>
          {extension.scope === "project" && <Badge>This project</Badge>}
        </>
      }
      description={visible(extension.description)}
      actions={
        <>
          {state !== "on" && (
            <Button
              small
              variant={isOpen(extension) ? "primary" : undefined}
              aria-label={`${state === "off" ? "Turn on" : "Allow"} ${name}`}
              disabled={disabled}
              onClick={props.onAllow}
            >
              {state === "off" ? "Turn on" : "Allow"}
            </Button>
          )}
          {state !== "off" && (
            <Button small aria-label={`Turn off ${name}`} disabled={disabled} onClick={props.onTurnOff}>
              Turn off
            </Button>
          )}
          <Button
            small
            variant="ghost"
            aria-label={`Remove ${name}`}
            disabled={disabled}
            onClick={props.onRemove}
          >
            Remove
          </Button>
        </>
      }
    >
      <Disclosure
        summary="What it contains"
        open={open}
        onToggle={(event) => setOpen(event.currentTarget.open)}
      >
        <Contents extension={extension} />
      </Disclosure>
    </Entry>
  );
}

/** Everything the user agrees to, with hidden characters made visible. */
function Contents({ extension }: { extension: Extension }) {
  const { mcp_servers: servers, profiles, hooks, homepage } = extension;
  const definitions = (values: object) => (
    <CodeBlock wrap tabIndex={0}>
      {visibleFile(JSON.stringify(values, null, 2))}
    </CodeBlock>
  );
  const list = (names: string[]) => names.map(visible).join(", ");
  return (
    <dl className="extension-contents">
      {extension.requires && <Part name="Needs">{visible(extension.requires)}</Part>}
      {Object.keys(servers).length > 0 && (
        <Part name="Starts programs or sends data to these addresses">{definitions(servers)}</Part>
      )}
      {hooks.before_tool.length > 0 && (
        <Part name="Runs programs before tool calls, which can change or stop them">
          {definitions(hooks.before_tool)}
        </Part>
      )}
      {hooks.after_tool.length > 0 && (
        <Part name="Runs programs after tool calls, which read the results and can change or withhold them">
          {definitions(hooks.after_tool)}
        </Part>
      )}
      {extension.commands.length > 0 && (
        <Part name="Commands">{list(extension.commands.map((command) => `/${command}`))}</Part>
      )}
      {extension.skills.length > 0 && <Part name="Skills">{list(extension.skills)}</Part>}
      {Object.keys(profiles).length > 0 && <Part name="Agent profiles">{definitions(profiles)}</Part>}
      {extension.prompts.length > 0 && (
        <Part name="Replaces these prompts of persuader">{list(extension.prompts)}</Part>
      )}
      {extension.unknown.length > 0 && (
        <Part name="Not supported by this version of persuader">{list(extension.unknown)}</Part>
      )}
      <Part name="Folder">
        <code>{visible(extension.dir)}</code>
      </Part>
      {homepage && (
        <Part name="Homepage">
          <Button small variant="ghost" onClick={() => void openLink(homepage)}>
            {visible(homepage)}
          </Button>
        </Part>
      )}
    </dl>
  );
}

const Part = ({ name, children }: { name: string; children: ReactNode }) => (
  <>
    <dt>{name}</dt>
    <dd>{children}</dd>
  </>
);

function InstallForm(props: {
  project: string | null;
  busy: boolean;
  onInstall: (source: string, scope: ExtensionScope) => Promise<boolean>;
}) {
  const [source, setSource] = useState("");
  const [chosen, setScope] = useState<ExtensionScope>("user");
  const scope = props.project === null ? "user" : chosen;
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (source.trim() !== "" && (await props.onInstall(source.trim(), scope))) setSource("");
  };
  return (
    <Panel small title="Install from elsewhere">
      <form className="library-form" aria-label="Install from elsewhere" onSubmit={(event) => void submit(event)}>
        <Field
          label="Folder or address of a Git repository"
          hint="For a folder in a repository add it behind a #: https://example.com/tools.git#extensions/kit"
        >
          {(control) => (
            <div className="row extension-source">
              <Input
                {...control}
                value={source}
                autoComplete="off"
                spellCheck={false}
                onChange={(event) => setSource(event.target.value)}
              />
              <Button
                onClick={async () => {
                  const folder = await chooseExtension();
                  if (folder) setSource(folder);
                }}
              >
                Choose folder
              </Button>
            </div>
          )}
        </Field>
        <div className="row">
          {props.project !== null && (
            <Segment
              label="Install for"
              options={[
                { value: "user", label: "All projects" },
                { value: "project", label: "This project" },
              ]}
              value={scope}
              onChange={setScope}
            />
          )}
          <Button type="submit" disabled={props.busy || source.trim() === ""}>
            Install
          </Button>
        </div>
      </form>
    </Panel>
  );
}
