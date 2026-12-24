// The model library for all views: the sources of models with what their servers
// offer, and the choice of a model for the open chat.
import { Typeahead, type TypeaheadOption, type TypeaheadProps } from "@uxmichael/glut";
import { useCallback, useId, useMemo, useRef, useState } from "react";
import {
  libraryModels,
  loadLibrary,
  type Library,
  type LibraryModel,
  type ModelSource,
  type Settings,
  type SourceModels,
} from "./api";
import { t, useTexts } from "./i18n";
import { useSettings } from "./settings";

export interface LibraryState {
  /** Null until it is first needed. */
  library: Library | null;
  error: string | null;
  /** By source; missing while they load. */
  models: Record<string, SourceModels>;
  /** Asks the servers, unless that has happened already. */
  loadOnce: () => void;
  reload: () => Promise<void>;
  /** Asks one server again. */
  reloadSource: (id: string) => Promise<void>;
  /** Shows the library a change returned and asks the servers that may differ. */
  changed: (library: Library, id: string) => void;
}

export function useLibrary(): LibraryState {
  const [library, setLibrary] = useState<Library | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [models, setModels] = useState<Record<string, SourceModels>>({});
  const started = useRef(false);
  // An older answer of a server does not replace a newer one.
  const latest = useRef<Record<string, number>>({});

  const reloadSource = useCallback(async (id: string) => {
    const mine = (latest.current[id] ?? 0) + 1;
    latest.current[id] = mine;
    let answer: SourceModels;
    try {
      answer = await libraryModels(id);
    } catch (reason) {
      answer = { models: [], problem: String(reason) };
    }
    if (latest.current[id] === mine) setModels((current) => ({ ...current, [id]: answer }));
  }, []);

  const reload = useCallback(async () => {
    started.current = true;
    setModels({});
    try {
      const next = await loadLibrary();
      setLibrary(next);
      setError(null);
      await Promise.all(next.sources.map(({ id }) => reloadSource(id)));
    } catch (reason) {
      started.current = false;
      setError(String(reason));
    }
  }, [reloadSource]);

  const loadOnce = useCallback(() => {
    if (!started.current) void reload();
  }, [reload]);

  const changed = useCallback(
    (next: Library, id: string) => {
      setLibrary(next);
      setModels(({ [id]: _, ...rest }) => rest);
      if (next.sources.some((source) => source.id === id)) void reloadSource(id);
    },
    [reloadSource],
  );

  return { library, error, models, loadOnce, reload, reloadSource, changed };
}

export interface Row extends LibraryModel {
  source: ModelSource;
  favorite: boolean;
  hidden: boolean;
}

/** The models of all sources loaded so far. */
export function rowsOf({ library, models }: LibraryState, settings: Settings): Row[] {
  const favorites = new Set(settings.favoriteModels);
  const hidden = new Set(settings.hiddenModels);
  return (library?.sources ?? []).flatMap((source) =>
    (models[source.id]?.models ?? []).map((model) => ({
      ...model,
      source,
      favorite: favorites.has(model.id),
      hidden: hidden.has(model.id),
    })),
  );
}

/** The favorites first, also those whose server does not answer. */
export function choices(
  rows: Row[],
  settings: Settings,
  current: string,
  currentDetail = t("chat:model.inUse"),
): TypeaheadOption[] {
  const favorites = settings.favoriteModels.map((id) => ({ value: id, label: id, detail: t("chat:model.favorite") }));
  const others = rows
    .filter((row) => !row.favorite && !row.hidden)
    .map(({ id, source }) => ({ value: id, label: id, detail: source.name }));
  const options = [...favorites, ...others];
  if (current !== "" && !options.some(({ value }) => value === current)) {
    options.unshift({ value: current, label: current, detail: currentDetail });
  }
  return options;
}

/** A model of a setting. While no source has a list, its name can be typed. */
export function LibraryModelInput(
  props: { library: LibraryState } & Pick<
    TypeaheadProps,
    "id" | "value" | "placeholder" | "describedBy" | "invalid" | "onChange"
  >,
) {
  const t = useTexts();
  const { library, ...input } = props;
  const { settings } = useSettings();
  const options = useMemo(() => {
    const rows = rowsOf(library, settings);
    return rows.length > 0 ? choices(rows, settings, input.value, t("chat:model.setHere")) : null;
  }, [library.library, library.models, settings, input.value, t]);
  return <Typeahead {...input} options={options} onFocus={library.loadOnce} />;
}

/** Changes the model of the open chat. */
export function ModelPicker(props: {
  library: LibraryState;
  value: string;
  disabled: boolean;
  onChange: (model: string) => void;
}) {
  const t = useTexts();
  const { library, value, disabled, onChange } = props;
  const { settings } = useSettings();
  const id = useId();
  const options = useMemo(
    () => choices(rowsOf(library, settings), settings, value),
    [library.library, library.models, settings, value, t],
  );
  return (
    <div className="row model-picker">
      <label htmlFor={id}>{t("chat:composer.model")}</label>
      <Typeahead
        above
        id={id}
        options={options}
        value={value}
        disabled={disabled}
        onFocus={library.loadOnce}
        onChange={onChange}
      />
    </div>
  );
}
