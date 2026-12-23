// The model library: the sources of models at the side, their models with context
// window and prices as a table, and forms for profiles and own values. The rules
// for both are in the crate persuader-models; a refusal names its field.
import {
  Badge,
  Button,
  Checkbox,
  DataTable,
  Field,
  IconToggle,
  Input,
  Notice,
  Panel,
  SideNav,
  StarIcon,
  Typeahead,
  type Column,
  type Sorting,
} from "@uxmichael/glut";
import { useEffect, useMemo, useState, type FormEvent, type ReactNode } from "react";
import {
  confirmDelete,
  deleteModel,
  deleteProfile,
  listProviders,
  saveModel,
  saveProfile,
  type ModelSource,
  type ModelValues,
  type Profile,
  type Provider,
  type Refused,
} from "./api";
import { rowsOf, type LibraryState, type Row } from "./library";
import { useSettings } from "./settings";

/** Rows shown at once; the search narrows a longer list. */
const MAX_ROWS = 200;

const ALL = "";
/** No source has this id: it starts with a letter or digit. */
const FAVORITES = "*";

const tokens = new Intl.NumberFormat("en");
const price = new Intl.NumberFormat("en", { minimumFractionDigits: 2, maximumFractionDigits: 4 });

const GROUPS: Record<ModelSource["kind"], string> = {
  config: "Providers",
  claudeCli: "Providers",
  profile: "Profiles",
};

/** How a column orders; models without the value come last either way. */
const VALUES: Record<string, (row: Row) => string | number | undefined> = {
  name: ({ id }) => id.toLowerCase(),
  context: ({ values }) => values.context_window,
  output: ({ values }) => values.max_output_tokens,
  input_price: ({ values }) => values.input_price,
  output_price: ({ values }) => values.output_price,
};

export function sorted(rows: Row[], { key, descending }: Sorting): Row[] {
  const value = VALUES[key]!;
  return rows.toSorted((a, b) => {
    const [x, y] = [value(a), value(b)];
    if (x === undefined || y === undefined) return Number(x === undefined) - Number(y === undefined);
    return (x < y ? -1 : x > y ? 1 : 0) * (descending ? -1 : 1);
  });
}

type Editing =
  | { kind: "profile"; source: ModelSource | null }
  | { kind: "model"; source: ModelSource; row: Row | null };

export function ModelsView({ state }: { state: LibraryState }) {
  const { library, error, models, loadOnce, reload, reloadSource, changed } = state;
  const { settings, change } = useSettings();
  const [selected, setSelected] = useState(ALL);
  const [query, setQuery] = useState("");
  const [showHidden, setShowHidden] = useState(false);
  const [sorting, setSorting] = useState<Sorting>({ key: "name", descending: false });
  const [editing, setEditing] = useState<Editing | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  useEffect(loadOnce, [loadOnce]);

  const sources = library?.sources ?? [];
  const source = sources.find(({ id }) => id === selected);
  const all = useMemo(() => rowsOf(state, settings), [library, models, settings]);
  const inView = all.filter((row) =>
    selected === FAVORITES ? row.favorite : !source || row.source.id === source.id,
  );
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const hiddenCount = inView.filter((row) => row.hidden).length;
  const rows = sorted(
    inView.filter(
      (row) =>
        (showHidden || !row.hidden) &&
        words.every((word) => `${row.id} ${row.source.name}`.toLowerCase().includes(word)),
    ),
    sorting,
  );
  const asked = source ? [source] : sources;
  const loading = library === null ? error === null : asked.some(({ id }) => !models[id]);

  const run = async (request: () => Promise<void>) => {
    try {
      await request();
      setFailure(null);
    } catch (reason) {
      setFailure(String(reason));
    }
  };

  const columns: Column<Row>[] = [
    {
      key: "favorite",
      header: <span className="visually-hidden">Favorite</span>,
      cell: (row) => (
        <IconToggle
          label={`Favorite ${row.id}`}
          pressed={row.favorite}
          icon={<StarIcon />}
          onChange={(on) => void change({ kind: "favoriteModel", model: row.id, on })}
        />
      ),
    },
    {
      key: "name",
      header: "Model",
      sortable: true,
      cell: (row) => (
        <span className="model-name">
          <code>{source ? row.name : row.id}</code>
          {row.own && <Badge>own values</Badge>}
          {row.hidden && <Badge>hidden</Badge>}
        </span>
      ),
    },
    ...(
      [
        ["context", "Context", (row) => row.values.context_window, tokens],
        ["output", "Max. output", (row) => row.values.max_output_tokens, tokens],
        ["input_price", "Input $/M", (row) => row.values.input_price, price],
        ["output_price", "Output $/M", (row) => row.values.output_price, price],
      ] satisfies [string, string, (row: Row) => number | undefined, Intl.NumberFormat][]
    ).map(([key, header, value, format]) => ({
      key,
      header,
      numeric: true,
      sortable: true,
      cell: (row: Row) => {
        const number = value(row);
        return number === undefined ? <span className="origin">–</span> : format.format(number);
      },
    })),
    {
      key: "actions",
      header: <span className="visually-hidden">Actions</span>,
      cell: (row) => (
        <span className="row model-actions">
          <Button
            small
            variant="ghost"
            aria-label={`Edit ${row.id}`}
            onClick={() => setEditing({ kind: "model", source: row.source, row })}
          >
            Edit
          </Button>
          <Button
            small
            variant="ghost"
            aria-label={`${row.hidden ? "Show" : "Hide"} ${row.id}`}
            onClick={() => void change({ kind: "hideModel", model: row.id, on: !row.hidden })}
          >
            {row.hidden ? "Show" : "Hide"}
          </Button>
        </span>
      ),
    },
  ];

  const select = (id: string) => {
    setSelected(id);
    setEditing(null);
  };

  let content: ReactNode;
  if (editing?.kind === "profile") {
    content = (
      <ProfileForm
        key={editing.source?.id ?? "new"}
        source={editing.source}
        onCancel={() => setEditing(null)}
        onSave={async (id, profile) => {
          changed(await saveProfile(id, profile, editing.source === null), id);
          select(id);
        }}
      />
    );
  } else if (editing?.kind === "model") {
    const { row } = editing;
    content = (
      <ModelForm
        key={row?.id ?? "new"}
        source={editing.source}
        row={row}
        onCancel={() => setEditing(null)}
        onSave={async (id, values) => {
          await saveModel(id, values);
          await reloadSource(editing.source.id);
          setEditing(null);
        }}
        onReset={
          row?.own
            ? async () => {
                await deleteModel(row.id);
                await reloadSource(editing.source.id);
                setEditing(null);
              }
            : undefined
        }
      />
    );
  } else {
    content = (
      <>
        {source && (
          <SourceHead
            source={source}
            onEdit={() => setEditing({ kind: "profile", source })}
            onDelete={async () => {
              if (!(await confirmDelete(source.name))) return;
              await run(async () => {
                changed(await deleteProfile(source.id), source.id);
                setSelected(ALL);
              });
            }}
          />
        )}
        {asked.map(({ id, name }) =>
          models[id]?.problem ? (
            <Notice key={id} kind="warn" title={`${name}: the list of models is missing`}>
              {models[id].problem}
            </Notice>
          ) : null,
        )}
        <div className="row models-toolbar">
          <Input
            type="search"
            aria-label="Search models"
            placeholder="Search models"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
          {(hiddenCount > 0 || showHidden) && (
            <Checkbox checked={showHidden} onChange={(event) => setShowHidden(event.target.checked)}>
              Show hidden ({hiddenCount})
            </Checkbox>
          )}
          <Button onClick={() => void (source ? reloadSource(source.id) : reload())}>Reload</Button>
          {source && (
            <Button onClick={() => setEditing({ kind: "model", source, row: null })}>
              Add model
            </Button>
          )}
        </div>
        <Panel
          className="models-table"
          footer={
            rows.length > MAX_ROWS
              ? `${rows.length - MAX_ROWS} more, search to narrow the list`
              : "Context and output in tokens, prices in USD per million tokens."
          }
        >
          <DataTable
            label="Models"
            columns={columns}
            rows={rows.slice(0, MAX_ROWS)}
            rowKey={(row) => row.id}
            sorting={sorting}
            onSort={setSorting}
            empty={
              loading
                ? "Loading the models…"
                : selected === FAVORITES && query === ""
                  ? "Mark models with the star. They come first when you choose a model in the chat."
                  : sources.length === 0
                    ? "Add a profile to see the models of a provider."
                    : "No model matches."
            }
          />
        </Panel>
      </>
    );
  }

  return (
    <div className="settings">
      <nav aria-label="Model library">
        <SideNav
          items={[
            { value: ALL, label: "All models" },
            { value: FAVORITES, label: "Favorites" },
            ...sources.map(({ id, name, kind }) => ({ value: id, label: name, group: GROUPS[kind] })),
          ]}
          value={editing?.kind === "profile" && !editing.source ? null : selected}
          onChange={select}
        />
        <div className="models-add">
          <Button small onClick={() => setEditing({ kind: "profile", source: null })}>
            Add profile
          </Button>
        </div>
      </nav>
      <main className="models">
        {!editing && (
          <h2 className="title-2">
            {source ? source.name : selected === FAVORITES ? "Favorites" : "All models"}
          </h2>
        )}
        {(error ?? library?.error) && (
          <Notice kind="danger" title="The model library could not be read">
            {error ?? library?.error}
          </Notice>
        )}
        {failure && (
          <Notice kind="danger" title="That did not work">
            {failure}
          </Notice>
        )}
        {content}
      </main>
    </div>
  );
}

function SourceHead(props: { source: ModelSource; onEdit: () => void; onDelete: () => void }) {
  const { source } = props;
  const facts = [
    source.kind === "claudeCli" ? "Your Claude subscription, without an API key" : source.provider,
    source.baseUrl,
    source.apiKeyEnv && `API key from ${source.apiKeyEnv}`,
  ].filter(Boolean);
  return (
    <>
      <div className="row source-head">
        <p className="origin">
          {facts.join(" · ")}
          {source.kind === "config" && ". It comes from your user config, see Settings."}
        </p>
        {source.kind === "profile" && (
          <>
            <Button small onClick={props.onEdit}>
              Edit profile
            </Button>
            <Button small variant="danger" onClick={props.onDelete}>
              Delete profile
            </Button>
          </>
        )}
      </div>
      {source.keyMissing && (
        <Notice kind="warn" title={`The environment variable ${source.apiKeyEnv} is not set`}>
          Set it to the API key and start the app again.
        </Notice>
      )}
    </>
  );
}

/** Runs the save of a form and keeps what was refused. */
function useSave() {
  const [refused, setRefused] = useState<Refused | null>(null);
  const [saving, setSaving] = useState(false);
  return {
    saving,
    /** The mistake in the field with this key. */
    errorOf: (field: string) => (refused?.field === field ? refused.message : undefined),
    general: refused?.field === null ? refused.message : undefined,
    refuse: setRefused,
    save: async (request: () => Promise<void>) => {
      setSaving(true);
      setRefused(null);
      try {
        await request();
      } catch (reason) {
        const known = reason !== null && typeof reason === "object" && "message" in reason;
        setRefused(known ? (reason as Refused) : { field: null, message: String(reason) });
      } finally {
        setSaving(false);
      }
    },
  };
}

function FormPanel(props: {
  title: string;
  subtitle?: string;
  form: ReturnType<typeof useSave>;
  onSubmit: () => void;
  onCancel: () => void;
  /** More buttons. */
  actions?: ReactNode;
  children: ReactNode;
}) {
  const { form } = props;
  return (
    <Panel title={props.title} subtitle={props.subtitle}>
      <form
        className="library-form"
        aria-label={props.title}
        onSubmit={(event: FormEvent) => {
          event.preventDefault();
          if (!form.saving) props.onSubmit();
        }}
      >
        {props.children}
        {form.general && (
          <Notice kind="danger" title="Could not save">
            {form.general}
          </Notice>
        )}
        <div className="row">
          <Button type="submit" variant="primary" disabled={form.saving}>
            Save
          </Button>
          <Button variant="ghost" disabled={form.saving} onClick={props.onCancel}>
            Cancel
          </Button>
          {props.actions}
        </div>
      </form>
    </Panel>
  );
}

function ProfileForm(props: {
  source: ModelSource | null;
  onSave: (id: string, profile: Profile) => Promise<void>;
  onCancel: () => void;
}) {
  const { source } = props;
  const [providers, setProviders] = useState<Provider[]>([]);
  const [id, setId] = useState(source?.id ?? "");
  const [name, setName] = useState(source && source.name !== source.id ? source.name : "");
  const [provider, setProvider] = useState(source?.provider ?? "");
  const [url, setUrl] = useState(source?.baseUrl ?? "");
  const [key, setKey] = useState(source?.apiKeyEnv ?? "");
  const form = useSave();

  useEffect(() => {
    let current = true;
    listProviders().then(
      (list) => current && setProviders(list),
      (reason) => current && form.refuse({ field: "provider", message: String(reason) }),
    );
    return () => {
      current = false;
    };
  }, []);

  const submit = () =>
    void form.save(() =>
      props.onSave(id.trim(), {
        provider,
        ...(name.trim() && { name: name.trim() }),
        ...(url.trim() && { base_url: url.trim() }),
        ...(key.trim() && { api_key_env: key.trim() }),
      }),
    );

  return (
    <FormPanel
      title={source ? `Edit ${source.name}` : "Add profile"}
      subtitle="A provider with its own account or server. The terminal can use it, too."
      form={form}
      onSubmit={submit}
      onCancel={props.onCancel}
    >
      <Field
        label="Provider"
        hint="For a server with an OpenAI compatible API choose OpenAI and enter its address."
        error={form.errorOf("provider")}
      >
        {(control) => (
          <Typeahead
            id={control.id}
            describedBy={control["aria-describedby"]}
            invalid={control["aria-invalid"]}
            placeholder="Search providers"
            options={providers.map(({ name, label }) => ({ value: name, label, detail: name }))}
            value={provider}
            onChange={setProvider}
          />
        )}
      </Field>
      <Field
        label="Id"
        hint={
          source
            ? "The id cannot be changed, because the names of the models begin with it."
            : `The names of the models begin with it: ${id.trim() || "work"}/model`
        }
        error={form.errorOf("id")}
      >
        {(control) => (
          <Input
            {...control}
            value={id}
            readOnly={source !== null}
            placeholder="work"
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => setId(event.target.value)}
          />
        )}
      </Field>
      <Field label="Name (optional)" error={form.errorOf("name")}>
        {(control) => (
          <Input
            {...control}
            value={name}
            placeholder="OpenAI at work"
            onChange={(event) => setName(event.target.value)}
          />
        )}
      </Field>
      <Field
        label="Address (optional)"
        hint="Only for your own server or a proxy, otherwise the provider's address is used."
        error={form.errorOf("base_url")}
      >
        {(control) => (
          <Input
            {...control}
            value={url}
            placeholder="http://localhost:1234/v1"
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => setUrl(event.target.value)}
          />
        )}
      </Field>
      <Field
        label="Environment variable with the API key (optional)"
        hint="Its name, not the key. Without it the provider's usual variable is used, but never for your own address."
        error={form.errorOf("api_key_env")}
      >
        {(control) => (
          <Input
            {...control}
            value={key}
            placeholder="WORK_OPENAI_KEY"
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => setKey(event.target.value)}
          />
        )}
      </Field>
    </FormPanel>
  );
}

const NUMBERS: { key: keyof ModelValues; label: string; whole: boolean }[] = [
  { key: "context_window", label: "Context window (tokens)", whole: true },
  { key: "max_output_tokens", label: "Max. output (tokens)", whole: true },
  { key: "input_price", label: "Input price (USD per million tokens)", whole: false },
  { key: "output_price", label: "Output price (USD per million tokens)", whole: false },
];

function ModelForm(props: {
  source: ModelSource;
  row: Row | null;
  onSave: (id: string, values: ModelValues) => Promise<void>;
  /** Removes the user's values. */
  onReset?: () => Promise<void>;
  onCancel: () => void;
}) {
  const { source, row, onReset } = props;
  const [name, setName] = useState(row?.name ?? "");
  const [texts, setTexts] = useState<Partial<Record<keyof ModelValues, string>>>(() =>
    Object.fromEntries(Object.entries(row?.own ?? {}).map(([key, value]) => [key, String(value)])),
  );
  const form = useSave();

  const submit = () => {
    const values: ModelValues = {};
    for (const { key, whole } of NUMBERS) {
      // A decimal comma is common where the user may live.
      const text = (texts[key] ?? "").trim().replace(",", ".");
      if (text === "") continue;
      const number = Number(text);
      if (!Number.isFinite(number) || (whole && !Number.isSafeInteger(number))) {
        form.refuse({ field: key, message: whole ? "Enter a whole number." : "Enter a number." });
        return;
      }
      values[key] = number;
    }
    void form.save(() => props.onSave(`${source.id}/${name.trim()}`, values));
  };

  return (
    <FormPanel
      title={row ? `Edit ${row.id}` : "Add model"}
      subtitle={
        row
          ? "Your values win over the known ones. Empty fields keep those."
          : `For models that the list of ${source.name} lacks.`
      }
      form={form}
      onSubmit={submit}
      onCancel={props.onCancel}
      actions={
        onReset && (
          <Button variant="danger" disabled={form.saving} onClick={() => void form.save(onReset)}>
            Remove own values
          </Button>
        )
      }
    >
      {!row && (
        <Field label="Model" hint="As the provider calls it." error={form.errorOf("id")}>
          {(control) => (
            <Input
              {...control}
              value={name}
              autoComplete="off"
              spellCheck={false}
              onChange={(event) => setName(event.target.value)}
            />
          )}
        </Field>
      )}
      {NUMBERS.map(({ key, label }) => (
        <Field key={key} label={label} error={form.errorOf(key)}>
          {(control) => (
            <Input
              {...control}
              inputMode="decimal"
              value={texts[key] ?? ""}
              placeholder={row?.values[key] === undefined ? "unknown" : String(row.values[key])}
              onChange={(event) => setTexts({ ...texts, [key]: event.target.value })}
            />
          )}
        </Field>
      ))}
    </FormPanel>
  );
}
