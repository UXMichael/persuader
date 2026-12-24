// The app's own settings (gui.json) for all views, and the page that changes them.
// What the agent does is configured elsewhere, see sections.ts.
import {
  applyTheme,
  Button,
  Field,
  FileActions,
  FileList,
  FileName,
  Notice,
  Panel,
  Segment,
  Select,
  type Theme,
} from "@uxmichael/glut";
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useState } from "react";
import { changeSettings, type LoadedSettings, type Settings, type SettingsChange } from "./api";
import { applyLanguage, LANGUAGES, systemLanguage, useTexts, type LanguageChoice } from "./i18n";

export const DEFAULTS: Settings = {
  theme: "system",
  language: "system",
  project: null,
  openProjects: [],
  projects: [],
  setupSkipped: [],
  sidePanelCollapsed: false,
  taskListCollapsed: false,
  favoriteModels: [],
  hiddenModels: [],
};

interface SettingsState {
  settings: Settings;
  path: string;
  /** Why the file could not be read or written. */
  error: string | null;
  change: (change: SettingsChange) => Promise<void>;
}

const Context = createContext<SettingsState>({
  settings: DEFAULTS,
  path: "",
  error: null,
  change: async () => {},
});

export const SettingsProvider = Context.Provider;
export const useSettings = () => useContext(Context);

/** The settings after the start, and the way to change them. */
export function useSettingsState(loaded: LoadedSettings): SettingsState {
  const [settings, setSettings] = useState(loaded.settings);
  const [error, setError] = useState(loaded.error);
  const change = useCallback(async (request: SettingsChange) => {
    try {
      setSettings(await changeSettings(request));
      setError(null);
    } catch (reason) {
      setError(String(reason));
    }
  }, []);
  const { theme, language } = settings;
  useEffect(() => applyTheme(theme), [theme]);
  // Before anything is painted, so that no other language flashes up.
  useLayoutEffect(() => applyLanguage(language), [language]);
  return { settings, path: loaded.path, error, change };
}

const THEMES: Theme[] = ["system", "light", "dark"];

export function AppSettings(props: { project: string | null; onOpen: (project: string) => void }) {
  const t = useTexts();
  const { settings, change } = useSettings();
  return (
    <main className="app-settings">
      <h2 className="title-2">{t("settings:file.app")}</h2>
      <p className="page-description">
        {t("settings:app.description")}
      </p>
      <Panel small title={t("settings:app.appearance")}>
        <Segment
          label={t("settings:app.theme.label")}
          options={THEMES.map((value) => ({ value, label: t(`settings:app.theme.${value}`) }))}
          value={settings.theme}
          onChange={(theme) => void change({ kind: "theme", theme })}
        />
        <Field label={t("settings:app.language.label")} hint={t("settings:app.language.hint")}>
          {(control) => (
            <Select
              {...control}
              className="language"
              value={settings.language}
              onChange={(event) =>
                void change({ kind: "language", language: event.target.value as LanguageChoice })
              }
            >
              <option value="system">
                {t("settings:app.language.system", { language: LANGUAGES[systemLanguage()] })}
              </option>
              {Object.entries(LANGUAGES).map(([value, name]) => (
                <option key={value} value={value} lang={value}>
                  {name}
                </option>
              ))}
            </Select>
          )}
        </Field>
      </Panel>
      <Panel small title={t("settings:app.projects.title")} subtitle={t("settings:app.projects.subtitle")}>
        {settings.projects.length === 0 ? (
          <p className="origin">{t("settings:app.projects.empty")}</p>
        ) : (
          <FileList>
            {settings.projects.map((path) => (
              <li key={path}>
                <FileActions name={<FileName name={path} title={path} />}>
                  {path === props.project ? (
                    <span className="origin">{t("settings:app.projects.open")}</span>
                  ) : (
                    <>
                      <Button small aria-label={t("openNamed", { name: path })} onClick={() => props.onOpen(path)}>
                        {t("open")}
                      </Button>
                      {!settings.openProjects.includes(path) && (
                        <Button
                          small
                          variant="ghost"
                          aria-label={t("removeNamed", { name: path })}
                          onClick={() => void change({ kind: "forgetProject", path })}
                        >
                          {t("remove")}
                        </Button>
                      )}
                    </>
                  )}
                </FileActions>
              </li>
            ))}
          </FileList>
        )}
      </Panel>
    </main>
  );
}

export function SettingsError() {
  const t = useTexts();
  const { error } = useSettings();
  if (error === null) return null;
  return (
    <div className="notices">
      <Notice kind="danger" title={t("settings:app.error")}>
        {error}
      </Notice>
    </div>
  );
}
