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
import { fromSource, useTexts } from "./i18n";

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

const TONES = {
  new: "warn",
  changed: "warn",
  on: "ok",
  off: undefined,
} as const;

export function ExtensionsView(props: {
  project: string | null;
  state: ExtensionsState;
  /** The agents that run use the old state. */
  onChanged: (scope: ExtensionScope) => void;
}) {
  const t = useTexts();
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
      <h2 className="title-2">{t("extensions:title")}</h2>
      <p className="page-description">
        {t("extensions:intro")}
      </p>
      {error && (
        <Notice kind="danger" title={t("extensions:unreadable")}>
          {error}
        </Notice>
      )}
      {failure && (
        <Notice kind="danger" title={t("failed")}>
          {visible(failure)}
        </Notice>
      )}
      {waiting > 0 && (
        <Notice
          kind="warn"
          title={t("extensions:waiting", { count: waiting })}
        >
          {t("extensions:waitingHint")}
        </Notice>
      )}
      {overview?.problems.map((problem) => (
        <Notice key={problem} kind="warn" title={t("extensions:leftOut")}>
          {visible(problem)}
        </Notice>
      ))}
      <Panel small title={t("extensions:installed.title")}>
        {installed.length === 0 ? (
          <p className="origin">
            {overview ? t("extensions:installed.empty") : t("loading")}
          </p>
        ) : (
          <EntryList aria-label={t("extensions:installed.label")}>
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
      <Panel small title={t("extensions:catalog.title")} subtitle={t("extensions:catalog.subtitle")}>
        <EntryList aria-label={t("extensions:catalog.title")}>
          {(overview?.catalog ?? []).map((entry) => (
            <Entry
              key={entry.name}
              title={entry.name}
              meta={entry.version}
              description={
                entry.requires
                  ? t("extensions:catalog.needs", {
                      description: fromSource("catalog", entry.description),
                      requires: fromSource("catalog", entry.requires),
                    })
                  : fromSource("catalog", entry.description)
              }
              badges={installed.some(({ name }) => name === entry.name) && <Badge>{t("extensions:installed.title")}</Badge>}
              actions={
                !installed.some(({ name }) => name === entry.name) && (
                  <Button
                    small
                    aria-label={t("extensions:action.installNamed", { name: entry.name })}
                    disabled={busy}
                    onClick={() => void run(installExtension(project, entry.name, "user"))}
                  >
                    {t("extensions:action.install")}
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
  const t = useTexts();
  const { extension, disabled } = props;
  const { name, state } = extension;
  const [open, setOpen] = useState(isOpen(extension));
  return (
    <Entry
      title={name}
      meta={visible(extension.version)}
      badges={
        <>
          <Badge tone={TONES[state]}>{t(`extensions:state.${state}`)}</Badge>
          {extension.scope === "project" && <Badge>{t("scope.project")}</Badge>}
        </>
      }
      description={visible(fromSource("catalog", extension.description))}
      actions={
        <>
          {state !== "on" && (
            <Button
              small
              variant={isOpen(extension) ? "primary" : undefined}
              aria-label={t(`extensions:action.${state === "off" ? "turnOnNamed" : "allowNamed"}`, { name })}
              disabled={disabled}
              onClick={props.onAllow}
            >
              {t(`extensions:action.${state === "off" ? "turnOn" : "allow"}`)}
            </Button>
          )}
          {state !== "off" && (
            <Button small aria-label={t("extensions:action.turnOffNamed", { name })} disabled={disabled} onClick={props.onTurnOff}>
              {t("extensions:action.turnOff")}
            </Button>
          )}
          <Button
            small
            variant="ghost"
            aria-label={t("removeNamed", { name })}
            disabled={disabled}
            onClick={props.onRemove}
          >
            {t("remove")}
          </Button>
        </>
      }
    >
      <Disclosure
        summary={t("extensions:contents.title")}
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
  const t = useTexts();
  const { mcp_servers: servers, profiles, hooks, homepage } = extension;
  const definitions = (values: object) => (
    <CodeBlock wrap tabIndex={0}>
      {visibleFile(JSON.stringify(values, null, 2))}
    </CodeBlock>
  );
  const list = (names: string[]) => names.map(visible).join(", ");
  return (
    <dl className="extension-contents">
      {extension.requires && <Part name={t("extensions:contents.needs")}>{visible(fromSource("catalog", extension.requires))}</Part>}
      {Object.keys(servers).length > 0 && (
        <Part name={t("extensions:contents.servers")}>{definitions(servers)}</Part>
      )}
      {hooks.before_tool.length > 0 && (
        <Part name={t("extensions:contents.beforeTool")}>
          {definitions(hooks.before_tool)}
        </Part>
      )}
      {hooks.after_tool.length > 0 && (
        <Part name={t("extensions:contents.afterTool")}>
          {definitions(hooks.after_tool)}
        </Part>
      )}
      {extension.commands.length > 0 && (
        <Part name={t("extensions:contents.commands")}>{list(extension.commands.map((command) => `/${command}`))}</Part>
      )}
      {extension.skills.length > 0 && <Part name={t("extensions:contents.skills")}>{list(extension.skills)}</Part>}
      {Object.keys(profiles).length > 0 && <Part name={t("extensions:contents.profiles")}>{definitions(profiles)}</Part>}
      {extension.prompts.length > 0 && (
        <Part name={t("extensions:contents.prompts")}>{list(extension.prompts)}</Part>
      )}
      {extension.unknown.length > 0 && (
        <Part name={t("extensions:contents.unknown")}>{list(extension.unknown)}</Part>
      )}
      <Part name={t("extensions:contents.folder")}>
        <code>{visible(extension.dir)}</code>
      </Part>
      {homepage && (
        <Part name={t("extensions:contents.homepage")}>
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
  const t = useTexts();
  const [source, setSource] = useState("");
  const [chosen, setScope] = useState<ExtensionScope>("user");
  const scope = props.project === null ? "user" : chosen;
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (source.trim() !== "" && (await props.onInstall(source.trim(), scope))) setSource("");
  };
  return (
    <Panel small title={t("extensions:elsewhere.title")}>
      <form className="library-form" aria-label={t("extensions:elsewhere.title")} onSubmit={(event) => void submit(event)}>
        <Field
          label={t("extensions:elsewhere.source")}
          hint={t("extensions:elsewhere.hint")}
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
                {t("extensions:elsewhere.choose")}
              </Button>
            </div>
          )}
        </Field>
        <div className="row">
          {props.project !== null && (
            <Segment
              label={t("extensions:elsewhere.scope")}
              options={[
                { value: "user", label: t("scope.user") },
                { value: "project", label: t("scope.project") },
              ]}
              value={scope}
              onChange={setScope}
            />
          )}
          <Button type="submit" disabled={props.busy || source.trim() === ""}>
            {t("extensions:action.install")}
          </Button>
        </div>
      </form>
    </Panel>
  );
}
