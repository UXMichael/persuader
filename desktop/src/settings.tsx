// The app's own settings (gui.json) for all views, and the page that changes them.
// What the agent does is configured elsewhere, see sections.ts.
import { applyTheme, Button, FileActions, FileList, FileName, Notice, Panel, Segment, type Theme } from "@uxmichael/glut";
import { createContext, useCallback, useContext, useEffect, useState } from "react";
import { changeSettings, type LoadedSettings, type Settings, type SettingsChange } from "./api";

export const DEFAULTS: Settings = {
  theme: "system",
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
  const { theme } = settings;
  useEffect(() => applyTheme(theme), [theme]);
  return { settings, path: loaded.path, error, change };
}

const THEMES: { value: Theme; label: string }[] = [
  { value: "system", label: "Like the system" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

export function AppSettings(props: { project: string | null; onOpen: (project: string) => void }) {
  const { settings, change } = useSettings();
  return (
    <main className="app-settings">
      <h2 className="title-2">This app</h2>
      <p className="page-description">
        How the app looks and what it remembers. The terminal does not use these settings.
      </p>
      <Panel small title="Appearance">
        <Segment
          label="Theme"
          options={THEMES}
          value={settings.theme}
          onChange={(theme) => void change({ kind: "theme", theme })}
        />
      </Panel>
      <Panel small title="Projects" subtitle="Removing one from the list leaves its files alone.">
        {settings.projects.length === 0 ? (
          <p className="origin">Projects you open appear here.</p>
        ) : (
          <FileList>
            {settings.projects.map((path) => (
              <li key={path}>
                <FileActions name={<FileName name={path} title={path} />}>
                  {path === props.project ? (
                    <span className="origin">open</span>
                  ) : (
                    <>
                      <Button small aria-label={`Open ${path}`} onClick={() => props.onOpen(path)}>
                        Open
                      </Button>
                      {!settings.openProjects.includes(path) && (
                        <Button
                          small
                          variant="ghost"
                          aria-label={`Remove ${path}`}
                          onClick={() => void change({ kind: "forgetProject", path })}
                        >
                          Remove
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
  const { error } = useSettings();
  if (error === null) return null;
  return (
    <div className="notices">
      <Notice kind="danger" title="The settings of the app could not be read or saved">
        {error}
      </Notice>
    </div>
  );
}
