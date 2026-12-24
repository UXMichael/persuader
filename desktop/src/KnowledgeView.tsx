// What the model knows beyond the code: memory notes and documents. Both are
// read again when the view opens and after each answer, which may add notes.
import {
  Badge,
  Button,
  CodeBlock,
  Disclosure,
  Field,
  FileActions,
  FileList,
  FileName,
  ForgeSymbol,
  Input,
  Notice,
  Segment,
  Textarea,
  Thinking,
} from "@uxmichael/glut";
import { useCallback, useEffect, useState, type FormEvent, type ReactNode } from "react";
import type { Agent } from "./agent";
import {
  addDocuments,
  chooseDocuments,
  confirmDelete,
  deleteDocument,
  deleteNote,
  listDocuments,
  listNotes,
  readNote,
  searchDocuments,
  searchNotes,
  writeNote,
  type Documents,
  type Excerpt,
  type Found,
  type Note,
  type NoteText,
  type Scope,
} from "./api";
import { visible } from "./chat";
import { formatNumber, t, useTexts } from "./i18n";

const scopeOptions = () =>
  (["project", "user"] as const).map((value) => ({ value, label: t(`scope.${value}`) }));

/** Runs requests one at a time and keeps the reason when one fails. */
function useRequests() {
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = useCallback(async (request: () => Promise<void>) => {
    setRunning(true);
    setError(null);
    try {
      await request();
      return true;
    } catch (reason) {
      setError(String(reason));
      return false;
    } finally {
      setRunning(false);
    }
  }, []);
  return { running, error, run };
}

function Search(props: {
  label: string;
  disabled: boolean;
  onSearch: (query: string) => void;
  /** Set while results are shown. */
  onReset?: () => void;
}) {
  const t = useTexts();
  const [query, setQuery] = useState("");
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (query.trim() !== "") props.onSearch(query);
  };
  return (
    <form className="row search" role="search" onSubmit={submit}>
      <Input
        type="search"
        aria-label={props.label}
        placeholder={props.label}
        value={query}
        onChange={(event) => setQuery(event.target.value)}
      />
      <Button type="submit" disabled={props.disabled || query.trim() === ""}>
        {t("search")}
      </Button>
      {props.onReset && (
        <Button
          variant="ghost"
          onClick={() => {
            setQuery("");
            props.onReset!();
          }}
        >
          {t("knowledge:search.showAll")}
        </Button>
      )}
    </form>
  );
}

function Ranking({ found, count }: { found: Found; count: number }) {
  const t = useTexts();
  return (
    <p className="origin" role="status">
      {count === 0 ? t("knowledge:search.nothing") : t("knowledge:search.found", { total: count })}{" "}
      {found.semantic ? t("knowledge:search.byMeaning") : t("knowledge:search.byKeywords")}
      {found.warning && ` ${visible(found.warning)}`}
    </p>
  );
}

function NoteForm(props: {
  /** The note to change; without one a new note is written. */
  note?: Note & NoteText;
  disabled: boolean;
  onSave: (scope: Scope, text: NoteText) => void;
  onCancel: () => void;
}) {
  const t = useTexts();
  const { note } = props;
  const [scope, setScope] = useState<Scope>(note?.scope ?? "project");
  const [description, setDescription] = useState(note?.description ?? "");
  const [text, setText] = useState(note?.text ?? "");
  return (
    <form
      className="note-form"
      aria-label={note ? t("editNamed", { name: visible(note.name) }) : t("knowledge:note.new")}
      onSubmit={(event) => {
        event.preventDefault();
        props.onSave(scope, { description, text });
      }}
    >
      {!note && <Segment options={scopeOptions()} label={t("knowledge:note.scope")} value={scope} onChange={setScope} />}
      <Field label={t("knowledge:note.description")} hint={t("knowledge:note.descriptionHint")}>
        {(control) => (
          <Input
            {...control}
            autoFocus
            value={description}
            onChange={(event) => setDescription(event.target.value)}
          />
        )}
      </Field>
      <Field label={t("knowledge:note.text")} hint={t("knowledge:note.textHint")}>
        {(control) => (
          <Textarea
            {...control}
            rows={6}
            value={text}
            onChange={(event) => setText(event.target.value)}
          />
        )}
      </Field>
      <div className="row">
        <Button
          type="submit"
          variant="primary"
          disabled={props.disabled || description.trim() === "" || text.trim() === ""}
        >
          {t("knowledge:note.save")}
        </Button>
        <Button variant="ghost" onClick={props.onCancel}>
          {t("cancel")}
        </Button>
      </div>
    </form>
  );
}

function NoteEntry(props: {
  task: string;
  note: Note;
  disabled: boolean;
  onEdit: (note: Note & NoteText) => void;
  onDelete: (note: Note) => void;
}) {
  const t = useTexts();
  const { task, note, disabled } = props;
  const [content, setContent] = useState<NoteText | null>(null);
  const [error, setError] = useState<string | null>(null);
  const name = visible(note.name);
  return (
    <Disclosure
      summary={
        <>
          {visible(note.description)} <Badge>{t(`scope.${note.scope}`)}</Badge>
        </>
      }
      onToggle={(event) => {
        if (!event.currentTarget.open) return setContent(null);
        setError(null);
        readNote(task, note).then(setContent, (reason) => setError(String(reason)));
      }}
    >
      <p className="origin">{visible(note.path)}</p>
      {error && <p className="error">{error}</p>}
      {content && <p className="note-text">{visible(content.text)}</p>}
      <div className="row">
        <Button
          small
          aria-label={t("editNamed", { name })}
          disabled={disabled || !content}
          onClick={() => content && props.onEdit({ ...note, ...content })}
        >
          {t("edit")}
        </Button>
        <Button
          small
          variant="ghost"
          aria-label={t("deleteNamed", { name })}
          disabled={disabled}
          onClick={() => props.onDelete(note)}
        >
          {t("delete")}
        </Button>
      </div>
    </Disclosure>
  );
}

/** What both lists need: whether to read them, and whether they can change. */
interface ListProps {
  task: string;
  active: boolean;
  busy: boolean;
}

function Notes({ task, active, busy }: ListProps) {
  const t = useTexts();
  const [notes, setNotes] = useState<Note[] | null | undefined>(undefined);
  const [found, setFound] = useState<(Found & { notes: Note[] }) | null>(null);
  const [form, setForm] = useState<"new" | (Note & NoteText) | null>(null);
  const { running, error, run } = useRequests();
  const disabled = busy || running;

  const load = useCallback(async () => {
    setNotes(await listNotes(task));
    setFound(null);
  }, [task]);
  useEffect(() => {
    if (active && !busy) void run(load);
  }, [active, busy, load, run]);

  if (notes === null) return <p>{t("knowledge:note.off")}</p>;
  const shown = found?.notes ?? notes ?? [];
  return (
    <>
      <p className="description">
        {t("knowledge:note.intro")}
      </p>
      {error && (
        <Notice kind="danger" title={t("failed")}>
          {error}
        </Notice>
      )}
      {form ? (
        <NoteForm
          key={form === "new" ? "new" : `${form.scope}/${form.name}`}
          note={form === "new" ? undefined : form}
          disabled={disabled}
          onCancel={() => setForm(null)}
          onSave={async (scope, text) => {
            const name = form === "new" ? null : form.name;
            const saved = await run(async () => {
              await writeNote(task, scope, name, text);
              await load();
            });
            if (saved) setForm(null);
          }}
        />
      ) : (
        <Button variant="primary" onClick={() => setForm("new")}>
          {t("knowledge:note.new")}
        </Button>
      )}
      <Search
        label={t("knowledge:note.search")}
        disabled={disabled}
        onSearch={(query) => void run(async () => setFound(await searchNotes(task, query)))}
        onReset={found ? () => setFound(null) : undefined}
      />
      {found && <Ranking found={found} count={found.notes.length} />}
      {notes?.length === 0 && <p className="origin">{t("knowledge:note.empty")}</p>}
      <div className="entries">
        {shown.map((note) => (
          <NoteEntry
            task={task}
            key={`${note.scope}/${note.name}/${note.description}`}
            note={note}
            disabled={disabled}
            onEdit={setForm}
            onDelete={async (note) => {
              if (!(await confirmDelete(visible(note.name)))) return;
              await run(async () => {
                await deleteNote(task, note);
                await load();
              });
            }}
          />
        ))}
      </div>
    </>
  );
}

const size = (bytes: number) => `${formatNumber(Math.ceil(bytes / 1024))} KB`;

/** With `member` the documents that only this agent of the team has. */
export function DocumentList({
  task,
  active,
  busy,
  member,
  onChanged,
}: ListProps & { member?: string; onChanged?: () => Promise<void> }) {
  const t = useTexts();
  const [list, setList] = useState<Documents | undefined>(undefined);
  const [found, setFound] = useState<(Found & { excerpts: Excerpt[] }) | null>(null);
  const [scope, setScope] = useState<Scope>("project");
  const { running, error, run } = useRequests();
  const disabled = busy || running;

  const load = useCallback(async () => setList(await listDocuments(task, member)), [task, member]);
  useEffect(() => {
    if (active && !busy) void run(load);
  }, [active, busy, load, run]);

  if (list?.documents === null) return <p>{t("knowledge:document.off")}</p>;
  const documents = (list?.documents ?? []).filter((document) => document.scope === scope);

  const add = async (folder: boolean) => {
    const paths = await chooseDocuments(folder);
    if (!paths) return;
    await run(async () => {
      try {
        await addDocuments(task, scope, paths, member);
      } finally {
        // Some may be copied before one fails.
        await load();
        await onChanged?.();
      }
    });
  };

  let entries: ReactNode;
  if (found) {
    entries = (
      <>
        <Ranking found={found} count={found.excerpts.length} />
        <div className="entries">
          {found.excerpts.map((excerpt, index) => (
            <Disclosure
              key={index}
              summary={
                <>
                  {visible(excerpt.location)}{" "}
                  <span className="origin">{visible(excerpt.title)}</span>
                </>
              }
            >
              <CodeBlock wrap>{visible(excerpt.text)}</CodeBlock>
            </Disclosure>
          ))}
        </div>
      </>
    );
  } else {
    entries = (
      <>
        <div className="row documents-head">
          <Segment options={scopeOptions()} label={t("knowledge:document.scope")} value={scope} onChange={setScope} />
          <Button small disabled={disabled} onClick={() => void add(false)}>
            {t("knowledge:document.addFiles")}
          </Button>
          <Button small disabled={disabled} onClick={() => void add(true)}>
            {t("knowledge:document.addFolder")}
          </Button>
        </div>
        <p className="origin">
          {t("knowledge:document.copied")}
          {list?.formats && ` ${t("knowledge:document.formats", { formats: list.formats })}`}
        </p>
        {list && documents.length === 0 && <p className="origin">{t("knowledge:document.empty")}</p>}
        <FileList>
          {documents.map((document) => {
            const name = visible(document.name);
            return (
              <li key={document.name}>
                <FileActions
                  name={<FileName name={name} title={visible(document.path)} />}
                  size={size(document.bytes)}
                >
                  <Button
                    small
                    variant="ghost"
                    aria-label={t("deleteNamed", { name })}
                    disabled={disabled}
                    onClick={async () => {
                      if (!(await confirmDelete(name))) return;
                      await run(async () => {
                        await deleteDocument(task, document, member);
                        await load();
                        await onChanged?.();
                      });
                    }}
                  >
                    {t("delete")}
                  </Button>
                </FileActions>
              </li>
            );
          })}
        </FileList>
      </>
    );
  }

  return (
    <>
      <p className="description">
        {member === undefined ? t("knowledge:document.intro") : t("team:documents.intro")}
      </p>
      {error && (
        <Notice kind="danger" title={t("failed")}>
          {error}
        </Notice>
      )}
      {member === undefined && (
        <Search
          label={t("knowledge:document.search")}
          disabled={disabled}
          onSearch={(query) => void run(async () => setFound(await searchDocuments(task, query)))}
          onReset={found ? () => setFound(null) : undefined}
        />
      )}
      {running && member === undefined && (
        <Thinking symbol={<ForgeSymbol />}>{t("knowledge:document.searching")}</Thinking>
      )}
      {entries}
    </>
  );
}

/** Stays mounted while hidden, so that a half-written note is not lost. */
export function KnowledgeView({ agent, hidden }: { agent: Agent; hidden: boolean }) {
  const t = useTexts();
  const { task, status, busy } = agent;
  const [tab, setTab] = useState<"notes" | "documents">("notes");
  if (status.state !== "ready") {
    return (
      <main hidden={hidden}>
        <p>{t("knowledge:needsAgent")}</p>
      </main>
    );
  }
  if (!status.memory || !status.docs) {
    return (
      <main hidden={hidden}>
        <p>{t("knowledge:tooOld", { version: status.version })}</p>
      </main>
    );
  }
  return (
    <main className="knowledge" hidden={hidden}>
      <Segment
        label={t("knowledge:kind")}
        options={[
          { value: "notes", label: t("knowledge:notes") },
          { value: "documents", label: t("knowledge:documents") },
        ]}
        value={tab}
        onChange={setTab}
      />
      {busy && <p className="origin">{t("knowledge:busy")}</p>}
      <section aria-label={t("knowledge:notes")} hidden={tab !== "notes"}>
        <Notes task={task} active={!hidden && tab === "notes"} busy={busy} />
      </section>
      <section aria-label={t("knowledge:documents")} hidden={tab !== "documents"}>
        <DocumentList task={task} active={!hidden && tab === "documents"} busy={busy} />
      </section>
    </main>
  );
}
