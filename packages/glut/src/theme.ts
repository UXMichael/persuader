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
