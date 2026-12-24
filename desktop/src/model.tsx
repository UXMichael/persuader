// The provider and the model of an `llm` object. The provider comes from
// liter-llm's list or the custom `providers`; the model from the provider's
// own list, or is typed if it has none.
import { Button, Typeahead, type TypeaheadOption, type TypeaheadProps } from "@uxmichael/glut";
import { useContext, useEffect, useId, useMemo, useRef, useState } from "react";
import { listModels, listProviders, type Provider } from "./api";
import { resolve, type Json, type JsonObject } from "./config";
import { firstSet, Form, Frame, useAttributes, type FieldProps, type LlmContext } from "./fields";
import { t, useTexts } from "./i18n";
import { addresses, modelName, providerChoices, providerOf } from "./providers";

/** The keys that decide where the list comes from. */
const CONNECTION = [
  "api_key", "base_url", "model_hint", "load_env", "providers", "headers", "extra_headers",
  "bedrock", "blocked_networks",
];

type Listed =
  | { state: "loading" }
  | { state: "done"; models: string[] | null }
  | { state: "failed"; reason: string };

/** No address is known, so each one is asked only on request. */
const OUTSIDE: LlmContext = { overridden: false, addresses: [] };

/** Addresses the user agreed to ask since the app started. */
const agreed = new Set<string>();

/**
 * The models behind `connection`. They load by themselves, except from an
 * address that a project file names or that is still being typed: the request
 * carries the API key, and opening a project must not send it anywhere.
 */
function useModels(connection: JsonObject | null, main: boolean, known: string[]) {
  const [result, setResult] = useState<{ key: string; listed: Listed } | null>(null);
  const [, refresh] = useState(0);
  const latest = useRef("");
  const key = connection ? JSON.stringify(connection) : "";
  const unknown = connection
    ? addresses(connection).filter((address) => !known.includes(address) && !agreed.has(address))
    : [];

  const load = () => {
    if (!connection) return;
    latest.current = key;
    setResult({ key, listed: { state: "loading" } });
    const finish = (listed: Listed) => {
      if (latest.current === key) setResult({ key, listed });
    };
    listModels(connection, main).then(
      (models) => finish({ state: "done", models }),
      (reason) => finish({ state: "failed", reason: String(reason) }),
    );
  };
  const current = result?.key === key ? result.listed : null;
  const loadOnce = () => {
    if (current === null && unknown.length === 0) load();
  };

  // A half-typed key or address is not tried; then the field loads on focus.
  const model = connection?.model;
  useEffect(() => {
    loadOnce();
    return () => {
      latest.current = "";
    };
  }, [model]);

  return {
    listed: current,
    unknown,
    loadOnce,
    reload: load,
    agree: () => {
      for (const address of unknown) agreed.add(address);
      refresh((count) => count + 1);
      load();
    },
  };
}

/** A typeahead that shows the state of the frame around it. */
function FrameTypeahead({ describedBy, ...props }: TypeaheadProps) {
  const attributes = useAttributes();
  return (
    <Typeahead
      {...props}
      describedBy={[attributes["aria-describedby"], describedBy].filter(Boolean).join(" ")}
      invalid={attributes["aria-invalid"]}
    />
  );
}

/** How many models a server lists, and that `missing` is none of them. */
function listText(total: number, server: string | null, missing: string | null): string {
  if (missing === null) {
    return server === null ? t("settings:model.listed", { total }) : t("settings:model.listedFrom", { total, server });
  }
  return server === null
    ? t("settings:model.missing", { name: missing, total })
    : t("settings:model.missingFrom", { name: missing, total, server });
}

export function ModelFields(props: FieldProps & { llm: JsonObject; main: boolean }) {
  const t = useTexts();
  const { path, value, lower, llm, main, onChange } = props;
  const node = resolve(props.node);
  const { reportInvalid, llm: outside = OUTSIDE } = useContext(Form);
  const providerId = useId();
  const modelId = useId();
  const [builtIn, setBuiltIn] = useState<Provider[] | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  useEffect(() => {
    let current = true;
    listProviders().then(
      (list) => current && setBuiltIn(list),
      (reason) => {
        if (!current) return;
        setBuiltIn([]);
        setFailure(String(reason));
      },
    );
    return () => {
      current = false;
    };
  }, []);

  const choices = useMemo(() => providerChoices(builtIn ?? [], llm), [builtIn, llm.providers]);
  const own = typeof value === "string" ? value : undefined;
  const inherited = firstSet(lower)?.value;
  const model = own ?? (typeof inherited === "string" ? inherited : "");
  const provider = providerOf(model, choices);
  const name = modelName(model, provider);

  const incomplete = own !== undefined && provider?.start === own && !provider.complete;
  useEffect(() => {
    reportInvalid(path, incomplete ? t("validation:chooseModel") : null);
    return () => reportInvalid(path, null);
  }, [path, incomplete, reportInvalid, t]);

  let connection: JsonObject | null = null;
  if (provider?.lists && builtIn) {
    const all: Record<string, Json | undefined> = {
      ...llm,
      ...(main && outside.apiKey !== undefined && { api_key: outside.apiKey }),
      ...(main && outside.apiBase !== undefined && { base_url: outside.apiBase }),
    };
    connection = { model: provider.start };
    for (const key of CONNECTION) if (all[key] !== undefined) connection[key] = all[key];
  }
  const { listed, unknown, loadOnce, reload, agree } = useModels(
    connection,
    main,
    outside.addresses,
  );

  const models = listed?.state === "done" ? listed.models : null;
  const options = useMemo<TypeaheadOption[] | null>(() => {
    const usable = (models ?? [])
      .map((id) => ({ value: `${provider?.prefix ?? ""}${id}`, label: id }))
      // Without a prefix to remove, other ids would go to another provider.
      .filter((option) => provider?.claims.some((claim) => option.value.startsWith(claim)));
    return usable.length > 0 ? usable : null;
  }, [models, provider]);
  const missing =
    options !== null && name !== "" && !incomplete && !options.some((option) => option.value === model);

  const type = (text: string) => {
    if (!provider) return onChange(text === "" ? undefined : text);
    if (text === "") return onChange(provider.start);
    onChange(model === provider.start || model.startsWith(provider.prefix) ? provider.prefix + text : text);
  };
  const server = connection && typeof connection.base_url === "string" ? connection.base_url : null;

  return (
    <>
      <Frame
        {...props}
        id={providerId}
        name={t("settings:model.provider")}
        path={path.replace(/model$/, "provider")}
        node={{}}
        kind="string"
        description={t("settings:model.providerHint")}
      >
        <FrameTypeahead
          id={providerId}
          options={choices.map((choice) => ({
            value: choice.name,
            label: choice.label,
            detail: choice.custom ? t("settings:model.custom") : choice.name,
            problem: choice.problem,
          }))}
          value={own === undefined ? "" : (provider?.name ?? "")}
          placeholder={
            builtIn === null
              ? t("loading")
              : own === undefined && provider
                ? provider.label
                : t("settings:model.searchProviders")
          }
          onChange={(chosen) => {
            const next = choices.find((choice) => choice.name === chosen);
            if (next) onChange(next.start);
          }}
        />
        {failure && <p className="error">{t("settings:model.providersFailed", { reason: failure })}</p>}
      </Frame>
      <Frame
        {...props}
        id={modelId}
        node={node}
        kind="string"
        description={t("settings:model.modelHint")}
        overriding={main && outside.overridden ? t("settings:model.option") : undefined}
        onReset={() => onChange(undefined)}
      >
        <FrameTypeahead
          id={modelId}
          describedBy={`${modelId}-status`}
          options={options}
          value={own === undefined ? "" : options ? own : name}
          text={own === undefined ? "" : name}
          placeholder={
            own === undefined && name !== ""
              ? name
              : options
                ? t("settings:model.searchModels")
                : provider?.complete
                  ? t("settings:model.default")
                  : t("settings:model.name")
          }
          onFocus={loadOnce}
          onChange={options ? onChange : type}
        />
        <div className="row model-status">
          <span className={missing ? "overridden" : "origin"} id={`${modelId}-status`} role="status">
            {connection === null
              ? ""
              : unknown.length > 0
                ? t("settings:model.askFirst", { server: unknown.join(", ") })
                : listed === null
                  ? ""
                  : listed.state === "loading"
                    ? t("settings:model.loading")
                    : listed.state === "failed"
                      ? t("settings:model.failed", { reason: listed.reason })
                      : options === null
                        ? t("settings:model.noList")
                        : listText(options.length, server, missing ? name : null)}
          </span>
          {unknown.length > 0 ? (
            <Button small onClick={agree}>{t("settings:model.load")}</Button>
          ) : (
            listed &&
            listed.state !== "loading" && (
              <Button small variant="ghost" aria-label={t("settings:model.reload")} onClick={reload}>{t("reload")}</Button>
            )
          )}
        </div>
      </Frame>
    </>
  );
}
