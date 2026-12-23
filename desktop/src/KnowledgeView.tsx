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

const SCOPES: Record<Scope, string> = { project: "This project", user: "All projects" };
const SCOPE_OPTIONS = (["project", "user"] as const).map((value) => ({
  value,
  label: SCOPES[value],
}));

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
        Search
      </Button>
      {props.onReset && (
        <Button
          variant="ghost"
          onClick={() => {
            setQuery("");
            props.onReset!();
          }}
        >
          Show all
        </Button>
      )}
    </form>
  );
}

function Ranking({ found, count }: { found: Found; count: number }) {
  return (
    <p className="origin" role="status">
      {count === 0 ? "Nothing found." : `${count} found, best match first.`}{" "}
      {found.semantic ? "Ranked by meaning." : "Ranked by keywords."}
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
  const { note } = props;
  const [scope, setScope] = useState<Scope>(note?.scope ?? "project");
  const [description, setDescription] = useState(note?.description ?? "");
  const [text, setText] = useState(note?.text ?? "");
  return (
    <form
      className="note-form"
      aria-label={note ? `Edit ${visible(note.name)}` : "New note"}
      onSubmit={(event) => {
        event.preventDefault();
        props.onSave(scope, { description, text });
      }}
    >
      {!note && <Segment options={SCOPE_OPTIONS} label="Where the note applies" value={scope} onChange={setScope} />}
      <Field label="Description" hint="One line. The model sees it in every chat.">
        {(control) => (
          <Input
            {...control}
            autoFocus
            value={description}
            onChange={(event) => setDescription(event.target.value)}
          />
        )}
      </Field>
      <Field label="Text" hint="The model reads it when it needs the note.">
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
          Save note
        </Button>
        <Button variant="ghost" onClick={props.onCancel}>
          Cancel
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
  const { task, note, disabled } = props;
  const [content, setContent] = useState<NoteText | null>(null);
  const [error, setError] = useState<string | null>(null);
  const name = visible(note.name);
  return (
    <Disclosure
      summary={
        <>
          {visible(note.description)} <Badge>{SCOPES[note.scope]}</Badge>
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
          aria-label={`Edit ${name}`}
          disabled={disabled || !content}
          onClick={() => content && props.onEdit({ ...note, ...content })}
        >
          Edit
        </Button>
        <Button
          small
          variant="ghost"
          aria-label={`Delete ${name}`}
          disabled={disabled}
          onClick={() => props.onDelete(note)}
        >
          Delete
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

  if (notes === null) return <p>Memory is switched off in the config (memory).</p>;
  const shown = found?.notes ?? notes ?? [];
  return (
    <>
      <p className="description">
        Facts for later sessions. The model can add notes, too.
      </p>
      {error && (
        <Notice kind="danger" title="That did not work">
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
          New note
        </Button>
      )}
      <Search
        label="Search notes"
        disabled={disabled}
        onSearch={(query) => void run(async () => setFound(await searchNotes(task, query)))}
        onReset={found ? () => setFound(null) : undefined}
      />
      {found && <Ranking found={found} count={found.notes.length} />}
      {notes?.length === 0 && <p className="origin">No notes yet.</p>}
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

const size = (bytes: number) => `${Math.ceil(bytes / 1024).toLocaleString("en")} KB`;

function DocumentList({ task, active, busy }: ListProps) {
  const [list, setList] = useState<Documents | undefined>(undefined);
  const [found, setFound] = useState<(Found & { excerpts: Excerpt[] }) | null>(null);
  const [scope, setScope] = useState<Scope>("project");
  const { running, error, run } = useRequests();
  const disabled = busy || running;

  const load = useCallback(async () => setList(await listDocuments(task)), [task]);
  useEffect(() => {
    if (active && !busy) void run(load);
  }, [active, busy, load, run]);

  if (list?.documents === null) return <p>The semantic search is switched off in the config (rag).</p>;
  const documents = (list?.documents ?? []).filter((document) => document.scope === scope);

  const add = async (folder: boolean) => {
    const paths = await chooseDocuments(folder);
    if (!paths) return;
    await run(async () => {
      try {
        await addDocuments(task, scope, paths);
      } finally {
        // Some may be copied before one fails.
        await load();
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
          <Segment options={SCOPE_OPTIONS} label="Documents of" value={scope} onChange={setScope} />
          <Button small disabled={disabled} onClick={() => void add(false)}>
            Add files…
          </Button>
          <Button small disabled={disabled} onClick={() => void add(true)}>
            Add folder…
          </Button>
        </div>
        <p className="origin">
          Added files are copied and replace a document with the same name.
          {list?.formats && ` Formats: ${list.formats}.`}
        </p>
        {list && documents.length === 0 && <p className="origin">No documents yet.</p>}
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
                    aria-label={`Delete ${name}`}
                    disabled={disabled}
                    onClick={async () => {
                      if (!(await confirmDelete(name))) return;
                      await run(async () => {
                        await deleteDocument(task, document);
                        await load();
                      });
                    }}
                  >
                    Delete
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
        Manuals, specifications and other texts. Matching excerpts are added to your messages.
      </p>
      {error && (
        <Notice kind="danger" title="That did not work">
          {error}
        </Notice>
      )}
      <Search
        label="Search documents"
        disabled={disabled}
        onSearch={(query) => void run(async () => setFound(await searchDocuments(task, query)))}
        onReset={found ? () => setFound(null) : undefined}
      />
      {running && (
        <Thinking symbol={<ForgeSymbol />}>Thinking. The first search may load a model.</Thinking>
      )}
      {entries}
    </>
  );
}

/** Stays mounted while hidden, so that a half-written note is not lost. */
export function KnowledgeView({ agent, hidden }: { agent: Agent; hidden: boolean }) {
  const { task, status, busy } = agent;
  const [tab, setTab] = useState<"notes" | "documents">("notes");
  if (status.state !== "ready") {
    return (
      <main hidden={hidden}>
        <p>Start the agent to see its notes and documents.</p>
      </main>
    );
  }
  if (!status.memory || !status.docs) {
    return (
      <main hidden={hidden}>
        <p>persuader {status.version} cannot show them here. Install a newer version.</p>
      </main>
    );
  }
  return (
    <main className="knowledge" hidden={hidden}>
      <Segment
        label="Kind"
        options={[
          { value: "notes", label: "Notes" },
          { value: "documents", label: "Documents" },
        ]}
        value={tab}
        onChange={setTab}
      />
      {busy && <p className="origin">They can be searched and changed after this answer.</p>}
      <section aria-label="Notes" hidden={tab !== "notes"}>
        <Notes task={task} active={!hidden && tab === "notes"} busy={busy} />
      </section>
      <section aria-label="Documents" hidden={tab !== "documents"}>
        <DocumentList task={task} active={!hidden && tab === "documents"} busy={busy} />
      </section>
    </main>
  );
}
