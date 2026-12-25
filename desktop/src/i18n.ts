// The languages of the app. The texts are in `locales/<language>/`, a file (an
// i18next namespace) for each area; the English ones define the keys. Texts that
// reach the app from persuader itself, such as the descriptions in the config
// schema, are English and have their translation in `locales/<language>/sources/`.
//
// Import from here, not from react-i18next, so that i18next is set up.
import type { TranslatedLabels } from "@uxmichael/glut";
import i18next, { type ParseKeys, type TFunction } from "i18next";
import { initReactI18next, useTranslation } from "react-i18next";
import de from "./locales/de";
import deAgent from "./locales/de/sources/agent.json";
import deCatalog from "./locales/de/sources/catalog.json";
import deConfig from "./locales/de/sources/config.json";
import en from "./locales/en";

export { Trans } from "react-i18next";

/** Every language with its own name, so that everybody finds theirs. */
export const LANGUAGES = { en: "English", de: "Deutsch" } as const;
export type Language = keyof typeof LANGUAGES;
export type LanguageChoice = Language | "system";

declare module "i18next" {
  interface CustomTypeOptions {
    defaultNS: "common";
    resources: typeof en;
  }
}

type Area = keyof typeof en;
/** `common` first: keys without an area are looked up there. */
const AREAS = ["common", ...Object.keys(en).filter((area) => area !== "common")] as Area[];
/** A key of one area, for texts that are named outside of a component. */
export type Key<Name extends Area> = ParseKeys<Name>;

/** The first language of the system that the app has. */
export function systemLanguage(wanted: readonly string[] = navigator.languages): Language {
  for (const tag of wanted) {
    const language = tag.toLowerCase().split("-")[0]!;
    if (Object.hasOwn(LANGUAGES, language)) return language as Language;
  }
  return "en";
}

void i18next.use(initReactI18next).init({
  resources: { en, de },
  lng: systemLanguage(),
  fallbackLng: "en",
  supportedLngs: Object.keys(LANGUAGES),
  ns: AREAS,
  defaultNS: "common",
  // The texts are part of the app, so they are there at once.
  initAsync: false,
  // React escapes what it shows.
  interpolation: { escapeValue: false },
});

export const language = () => i18next.language as Language;

export function applyLanguage(choice: LanguageChoice) {
  const next = choice === "system" ? systemLanguage() : choice;
  document.documentElement.lang = next;
  if (next !== i18next.language) void i18next.changeLanguage(next);
}

type Translate = TFunction<["common", ...Exclude<Area, "common">[]]>;

/** For code outside of components: `t("chat:you")`; without an area it is `common`. */
export const t: Translate = i18next.t;

/** `t` for a component, which is rendered again when the language changes. */
export const useTexts = () => useTranslation(AREAS).t as unknown as Translate;

const SOURCES: Partial<Record<Language, Record<Source, Record<string, string>>>> = {
  de: { agent: deAgent, catalog: deCatalog, config: deConfig },
};
type Source = "agent" | "catalog" | "config";

/** The translation of an English text of persuader; an unknown text stays as it is. */
export function fromSource(source: Source, text: string): string {
  const texts = SOURCES[language()]?.[source];
  return texts && Object.hasOwn(texts, text) ? texts[text]! : text;
}

const formats = new Map<string, Intl.NumberFormat>();

/** A number in the notation of the language. */
export function formatNumber(value: number, options: Intl.NumberFormatOptions = {}): string {
  const key = `${language()} ${JSON.stringify(options)}`;
  let format = formats.get(key);
  if (!format) formats.set(key, (format = new Intl.NumberFormat(language(), options)));
  return format.format(value);
}

export const formatDate = (value: Date, options: Intl.DateTimeFormatOptions): string =>
  new Intl.DateTimeFormat(language(), options).format(value);

/** The texts of the component library. */
export function componentLabels(): TranslatedLabels {
  return {
    diff: {
      newFile: t("components:diff.newFile"),
      tooLarge: t("components:diff.tooLarge"),
      unchanged: t("components:diff.unchanged"),
      changes: (title) => t("components:diff.changes", { title }),
      comment: (line, removed) =>
        removed ? t("components:diff.commentRemovedLine", { line }) : t("components:diff.commentLine", { line }),
      commentText: t("components:diff.commentText"),
      addComment: t("components:diff.addComment"),
      cancelComment: t("components:diff.cancelComment"),
      removeComment: t("components:diff.removeComment"),
    },
    drawer: { close: t("close") },
    errorSummary: {
      title: (count) => t("components:errorSummary.title", { count }),
      more: (more) => t("components:errorSummary.more", { more }),
    },
    kanbanBoard: {
      empty: t("components:kanbanBoard.empty"),
      keys: t("components:kanbanBoard.keys"),
      moved: (card, lane) => t("components:kanbanBoard.moved", { card, lane }),
    },
    sideNav: { errors: (count) => t("components:errors", { count }) },
    sidePanel: {
      toggle: t("components:sidePanel.toggle"),
      expand: t("components:sidePanel.expand"),
      collapse: t("components:sidePanel.collapse"),
    },
    thinking: { thinking: t("chat:thinking") },
    todoList: {
      pending: t("components:todoList.pending"),
      active: t("components:todoList.active"),
      done: t("components:todoList.done"),
      progress: (done, total) => t("components:todoList.progress", { done, total }),
    },
    typeahead: {
      noMatch: t("components:typeahead.noMatch"),
      more: (more) => t("components:typeahead.more", { more }),
    },
  };
}
