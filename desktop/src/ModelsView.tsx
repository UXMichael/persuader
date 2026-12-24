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
import { formatNumber, useTexts, type Key } from "./i18n";
import { rowsOf, type LibraryState, type Row } from "./library";
import { useSettings } from "./settings";

/** Rows shown at once; the search narrows a longer list. */
const MAX_ROWS = 200;

const ALL = "";
/** No source has this id: it starts with a letter or digit. */
const FAVORITES = "*";

const tokens = (value: number) => formatNumber(value);
const price = (value: number) => formatNumber(value, { minimumFractionDigits: 2, maximumFractionDigits: 4 });

const GROUPS = { config: "providers", claudeCli: "providers", profile: "profiles" } as const;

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
  const t = useTexts();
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
      header: <span className="visually-hidden">{t("models:table.favorite")}</span>,
      cell: (row) => (
        <IconToggle
          label={t("models:table.favoriteNamed", { name: row.id })}
          pressed={row.favorite}
          icon={<StarIcon />}
          onChange={(on) => void change({ kind: "favoriteModel", model: row.id, on })}
        />
      ),
    },
    {
      key: "name",
      header: t("models:table.model"),
      sortable: true,
      cell: (row) => (
        <span className="model-name">
          <code>{source ? row.name : row.id}</code>
          {row.own && <Badge>{t("models:table.ownValues")}</Badge>}
          {row.hidden && <Badge>{t("models:table.hidden")}</Badge>}
        </span>
      ),
    },
    ...(
      [
        ["context", t("models:table.context"), (row) => row.values.context_window, tokens],
        ["output", t("models:table.maxOutput"), (row) => row.values.max_output_tokens, tokens],
        ["input_price", t("models:table.inputPrice"), (row) => row.values.input_price, price],
        ["output_price", t("models:table.outputPrice"), (row) => row.values.output_price, price],
      ] satisfies [string, string, (row: Row) => number | undefined, (value: number) => string][]
    ).map(([key, header, value, format]) => ({
      key,
      header,
      numeric: true,
      sortable: true,
      cell: (row: Row) => {
        const number = value(row);
        return number === undefined ? <span className="origin">–</span> : format(number);
      },
    })),
    {
      key: "actions",
      header: <span className="visually-hidden">{t("models:table.actions")}</span>,
      cell: (row) => (
        <span className="row model-actions">
          <Button
            small
            variant="ghost"
            aria-label={t("editNamed", { name: row.id })}
            onClick={() => setEditing({ kind: "model", source: row.source, row })}
          >
            {t("edit")}
          </Button>
          <Button
            small
            variant="ghost"
            aria-label={t(row.hidden ? "showNamed" : "hideNamed", { name: row.id })}
            onClick={() => void change({ kind: "hideModel", model: row.id, on: !row.hidden })}
          >
            {t(row.hidden ? "show" : "hide")}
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
            <Notice key={id} kind="warn" title={t("models:listMissing", { name })}>
              {models[id].problem}
            </Notice>
          ) : null,
        )}
        <div className="row models-toolbar">
          <Input
            type="search"
            aria-label={t("models:search")}
            placeholder={t("models:search")}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
          {(hiddenCount > 0 || showHidden) && (
            <Checkbox checked={showHidden} onChange={(event) => setShowHidden(event.target.checked)}>
              {t("models:showHidden", { hidden: hiddenCount })}
            </Checkbox>
          )}
          <Button onClick={() => void (source ? reloadSource(source.id) : reload())}>{t("reload")}</Button>
          {source && (
            <Button onClick={() => setEditing({ kind: "model", source, row: null })}>
              {t("models:addModel")}
            </Button>
          )}
        </div>
        <Panel
          className="models-table"
          footer={
            rows.length > MAX_ROWS
              ? t("models:table.more", { more: rows.length - MAX_ROWS })
              : t("models:table.units")
          }
        >
          <DataTable
            label={t("models:table.label")}
            columns={columns}
            rows={rows.slice(0, MAX_ROWS)}
            rowKey={(row) => row.id}
            sorting={sorting}
            onSort={setSorting}
            empty={
              loading
                ? t("models:table.loading")
                : selected === FAVORITES && query === ""
                  ? t("models:table.noFavorites")
                  : sources.length === 0
                    ? t("models:table.noSources")
                    : t("models:table.noMatch")
            }
          />
        </Panel>
      </>
    );
  }

  return (
    <div className="settings">
      <nav aria-label={t("models:library")}>
        <SideNav
          items={[
            { value: ALL, label: t("models:all") },
            { value: FAVORITES, label: t("models:favorites") },
            ...sources.map(({ id, name, kind }) => ({ value: id, label: name, group: t(`models:${GROUPS[kind]}`) })),
          ]}
          value={editing?.kind === "profile" && !editing.source ? null : selected}
          onChange={select}
        />
        <div className="models-add">
          <Button small onClick={() => setEditing({ kind: "profile", source: null })}>
            {t("models:addProfile")}
          </Button>
        </div>
      </nav>
      <main className="models">
        {!editing && (
          <h2 className="title-2">
            {source ? source.name : selected === FAVORITES ? t("models:favorites") : t("models:all")}
          </h2>
        )}
        {(error ?? library?.error) && (
          <Notice kind="danger" title={t("models:unreadable")}>
            {error ?? library?.error}
          </Notice>
        )}
        {failure && (
          <Notice kind="danger" title={t("failed")}>
            {failure}
          </Notice>
        )}
        {content}
      </main>
    </div>
  );
}

function SourceHead(props: { source: ModelSource; onEdit: () => void; onDelete: () => void }) {
  const t = useTexts();
  const { source } = props;
  const facts = [
    source.kind === "claudeCli" ? t("models:source.claudeCli") : source.provider,
    source.baseUrl,
    source.apiKeyEnv && t("models:source.keyFrom", { variable: source.apiKeyEnv }),
  ].filter(Boolean);
  return (
    <>
      <div className="row source-head">
        <p className="origin">
          {source.kind === "config"
            ? t("models:source.fromConfig", { facts: facts.join(" · ") })
            : facts.join(" · ")}
        </p>
        {source.kind === "profile" && (
          <>
            <Button small onClick={props.onEdit}>
              {t("models:source.edit")}
            </Button>
            <Button small variant="danger" onClick={props.onDelete}>
              {t("models:source.delete")}
            </Button>
          </>
        )}
      </div>
      {source.keyMissing && (
        <Notice kind="warn" title={t("models:source.keyMissing", { variable: source.apiKeyEnv })}>
          {t("models:source.keyMissingHint")}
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
  const t = useTexts();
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
          <Notice kind="danger" title={t("models:form.failed")}>
            {form.general}
          </Notice>
        )}
        <div className="row">
          <Button type="submit" variant="primary" disabled={form.saving}>
            {t("save")}
          </Button>
          <Button variant="ghost" disabled={form.saving} onClick={props.onCancel}>
            {t("cancel")}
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
  const t = useTexts();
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
      title={source ? t("editNamed", { name: source.name }) : t("models:addProfile")}
      subtitle={t("models:profile.subtitle")}
      form={form}
      onSubmit={submit}
      onCancel={props.onCancel}
    >
      <Field
        label={t("models:profile.provider")}
        hint={t("models:profile.providerHint")}
        error={form.errorOf("provider")}
      >
        {(control) => (
          <Typeahead
            id={control.id}
            describedBy={control["aria-describedby"]}
            invalid={control["aria-invalid"]}
            placeholder={t("models:profile.searchProviders")}
            options={providers.map(({ name, label }) => ({ value: name, label, detail: name }))}
            value={provider}
            onChange={setProvider}
          />
        )}
      </Field>
      <Field
        label={t("models:profile.id")}
        hint={
          source
            ? t("models:profile.idFixed")
            : t("models:profile.idHint", { example: `${id.trim() || "work"}/model` })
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
      <Field label={t("models:profile.name")} error={form.errorOf("name")}>
        {(control) => (
          <Input
            {...control}
            value={name}
            placeholder={t("models:profile.nameExample")}
            onChange={(event) => setName(event.target.value)}
          />
        )}
      </Field>
      <Field
        label={t("models:profile.address")}
        hint={t("models:profile.addressHint")}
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
        label={t("models:profile.key")}
        hint={t("models:profile.keyHint")}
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

const NUMBERS: { key: keyof ModelValues; label: Key<"models">; whole: boolean }[] = [
  { key: "context_window", label: "model.contextWindow", whole: true },
  { key: "max_output_tokens", label: "model.maxOutput", whole: true },
  { key: "input_price", label: "model.inputPrice", whole: false },
  { key: "output_price", label: "model.outputPrice", whole: false },
];

function ModelForm(props: {
  source: ModelSource;
  row: Row | null;
  onSave: (id: string, values: ModelValues) => Promise<void>;
  /** Removes the user's values. */
  onReset?: () => Promise<void>;
  onCancel: () => void;
}) {
  const t = useTexts();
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
        form.refuse({ field: key, message: whole ? t("models:form.wholeNumber") : t("models:form.number") });
        return;
      }
      values[key] = number;
    }
    void form.save(() => props.onSave(`${source.id}/${name.trim()}`, values));
  };

  return (
    <FormPanel
      title={row ? t("editNamed", { name: row.id }) : t("models:addModel")}
      subtitle={
        row
          ? t("models:model.editHint")
          : t("models:model.addHint", { source: source.name })
      }
      form={form}
      onSubmit={submit}
      onCancel={props.onCancel}
      actions={
        onReset && (
          <Button variant="danger" disabled={form.saving} onClick={() => void form.save(onReset)}>
            {t("models:model.reset")}
          </Button>
        )
      }
    >
      {!row && (
        <Field label={t("models:model.name")} hint={t("models:model.nameHint")} error={form.errorOf("id")}>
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
        <Field key={key} label={t(`models:${label}`)} error={form.errorOf(key)}>
          {(control) => (
            <Input
              {...control}
              inputMode="decimal"
              value={texts[key] ?? ""}
              placeholder={row?.values[key] === undefined ? t("models:model.unknown") : String(row.values[key])}
              onChange={(event) => setTexts({ ...texts, [key]: event.target.value })}
            />
          )}
        </Field>
      ))}
    </FormPanel>
  );
}
