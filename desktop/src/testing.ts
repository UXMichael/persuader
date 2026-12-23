// The app's settings for tests of the frontend: a small stand-in for the Rust
// side, which has its own tests (src-tauri/src/settings.rs).
import { vi } from "vitest";
import * as api from "./api";
import { DEFAULTS } from "./settings";

const toggle = (list: string[], entry: string, on: boolean) => [
  ...list.filter((other) => other !== entry),
  ...(on ? [entry] : []),
];

/** Needs `loadSettings` and `changeSettings` of `./api` to be mocks. */
export function startWith(start: Partial<api.Settings> = {}) {
  let settings: api.Settings = { ...DEFAULTS, ...start };
  vi.mocked(api.loadSettings).mockImplementation(async () => ({
    path: "/gui.json",
    settings,
    error: null,
  }));
  vi.mocked(api.changeSettings).mockImplementation(async (change) => {
    const { favoriteModels, hiddenModels, projects, setupSkipped } = settings;
    const next: Partial<api.Settings> =
      change.kind === "theme"
        ? { theme: change.theme }
        : change.kind === "openProject"
          ? { project: change.path, projects: change.path ? toggle(projects, change.path, true) : projects }
          : change.kind === "forgetProject"
            ? { projects: toggle(projects, change.path, false) }
            : change.kind === "skipSetup"
              ? { setupSkipped: toggle(setupSkipped, change.path, change.on) }
              : change.kind === "collapseSidePanel"
                ? { sidePanelCollapsed: change.on }
                : change.kind === "favoriteModel"
                  ? { favoriteModels: toggle(favoriteModels, change.model, change.on) }
                  : { hiddenModels: toggle(hiddenModels, change.model, change.on) };
    settings = { ...settings, ...next };
    return settings;
  });
}
