export type Theme = "system" | "light" | "dark";

/**
 * Keeps `data-theme` of the page at the light or dark theme of the system.
 * Returns a function that stops it.
 */
export function followSystemTheme(): () => void {
  const dark = window.matchMedia("(prefers-color-scheme: dark)");
  const apply = () => {
    document.documentElement.dataset.theme = dark.matches ? "dark" : "light";
  };
  apply();
  dark.addEventListener("change", apply);
  return () => dark.removeEventListener("change", apply);
}

/** Sets the theme the user chose. Returns a function to call before the next change. */
export function applyTheme(theme: Theme): () => void {
  if (theme === "system") return followSystemTheme();
  document.documentElement.dataset.theme = theme;
  return () => {};
}
