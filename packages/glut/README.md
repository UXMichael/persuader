# Glut for React

The design system "Glut" as React components: buttons, forms, navigation, tables, diffs, messages and
more, with a light and a dark theme. persuader's desktop app is built with it; the package knows
nothing about persuader and works in any React 19 application.

```sh
pnpm install          # once, from any package of the repository
pnpm storybook        # all components with examples and properties, http://localhost:6006
pnpm test             # behavior of the components, and every story renders
pnpm typecheck
pnpm build-storybook  # static page in storybook-static/
```

## Use it in another application

The package is not on npm. `pnpm pack` builds it and writes `uxmichael-glut-<version>.tgz`, which any
package manager installs:

```sh
pnpm add ./uxmichael-glut-0.1.0.tgz
```

The application needs a bundler that takes CSS and fonts, such as Vite.

```tsx
import { Button, followSystemTheme } from "@uxmichael/glut";
import "@uxmichael/glut/styles.css";
import "@uxmichael/glut/fonts.css"; // optional: ships the fonts with the application

followSystemTheme(); // or set data-theme="light" or "dark" on <html>

export const App = () => (
  <div className="g-root">
    <Button variant="primary">Start import</Button>
  </div>
);
```

- `g-root` around the content sets the font and the box model.
- Texts inside a component are English. `LabelsProvider` replaces them for everything inside it, for
  example with the texts of an i18n library; the `labels` property does it for one component.
- Controls have two heights: `--control-md` (40 px) in forms and dialogs, `--control-sm` (32 px, the
  property `small`) in toolbars, tables and lists. Use one of them per row. The width follows the text.
- `Select` and `Typeahead` can be `quiet` in toolbars: 32 px high, without a border and as wide as the value.
  They have no visible label there, so pass `aria-label` and `title` (`Select`) or `label` (`Typeahead`).
- Own styles use the tokens (`var(--space-4)`, `var(--ink-muted)`), never fixed values.
- `Thinking` takes the picture as `symbol`. `ForgeSymbol` is the logo of persuader; other applications
  leave it out or pass their own.
- `Terminal` is a separate import with its own styles, because it brings the terminal emulator
  [xterm.js](https://xtermjs.org): `@uxmichael/glut/terminal` and `@uxmichael/glut/terminal.css`. It draws
  and takes input; the application runs the program behind it. xterm.js writes `<style>` elements, so a
  Content Security Policy needs `style-src 'unsafe-inline'`.
- `BarChart` shows one series. Give the numbers in a table, too.
- `Message` shows what it gets. Sanitize formatted text of a model in the application.
- The fonts are under the SIL Open Font License. Pass its text on with the application; it is in each
  `@fontsource-variable/*` package.

## Change it

`src/styles/tokens.css` and `src/styles/components.css` are copies of `tokens.css` and
`components/bundle.css` of the design system (without the `@import` of Google Fonts). Change them there
first and copy them here.

A component takes a file in `src/components/`, an export in `src/index.ts` and stories next to it.
It gets everything through properties: no requests, no storage, nothing of an application. In this
repository applications use `src/` directly, so a change shows up at once; `dist/` is only for the
packed version.

Lines and several series in a chart have styles (`g-chart`) but no component yet.

## License

Copyright 2026 UXMichael. Licensed under the [Apache License, Version 2.0](LICENSE).
