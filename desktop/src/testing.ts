// The app's settings for tests of the frontend: a small stand-in for the Rust
// side, which has its own tests (src-tauri/src/settings.rs).
import { vi } from "vitest";
import * as api from "./api";
import { DEFAULTS } from "./settings";

const toggle = (list: string[], entry: string, on: boolean) => [
  ...list.filter((other) => other !== entry),
  ...(on ? [entry] : []),
];

/** Needs `loadSettings`, `changeSettings` and `listBoards` of `./api` to be mocks. */
export function startWith(start: Partial<api.Settings> = {}) {
  let settings: api.Settings = {
    ...DEFAULTS,
    openProjects: start.project ? [start.project] : [],
    ...start,
  };
  vi.mocked(api.listBoards).mockResolvedValue({ boards: [], problems: [] });
  vi.mocked(api.loadSettings).mockImplementation(async () => ({
    path: "/gui.json",
    settings,
    error: null,
  }));
  vi.mocked(api.changeSettings).mockImplementation(async (change) => {
    const { favoriteModels, hiddenModels, openProjects, projects, setupSkipped } = settings;
    const without = (path: string) => openProjects.filter((other) => other !== path);
    const next: Partial<api.Settings> =
      change.kind === "theme"
        ? { theme: change.theme }
        : change.kind === "language"
          ? { language: change.language }
        : change.kind === "openProject"
          ? {
              project: change.path,
              projects: toggle(projects, change.path, true),
              openProjects: openProjects.includes(change.path) ? openProjects : [...openProjects, change.path],
            }
          : change.kind === "closeProject"
            ? { project: without(change.path).at(-1) ?? null, openProjects: without(change.path) }
          : change.kind === "forgetProject"
            ? { projects: toggle(projects, change.path, false) }
            : change.kind === "skipSetup"
              ? { setupSkipped: toggle(setupSkipped, change.path, change.on) }
              : change.kind === "collapseSidePanel"
                ? { sidePanelCollapsed: change.on }
              : change.kind === "collapseTaskList"
                ? { taskListCollapsed: change.on }
                : change.kind === "favoriteModel"
                  ? { favoriteModels: toggle(favoriteModels, change.model, change.on) }
                  : { hiddenModels: toggle(hiddenModels, change.model, change.on) };
    settings = { ...settings, ...next };
    return settings;
  });
}
