import { create } from "storybook/theming";

// The values of the light theme in src/styles/tokens.css: Storybook calculates
// with its colors and cannot read variables.
export const theme = create({
  base: "light",
  brandTitle: "Glut",
  fontBase: '"Public Sans Variable", "Public Sans", system-ui, sans-serif',
  fontCode: '"JetBrains Mono Variable", "JetBrains Mono", ui-monospace, monospace',
  colorPrimary: "#c24705",
  colorSecondary: "#c24705",
  appBg: "#f4f5f7",
  appContentBg: "#ffffff",
  appPreviewBg: "#ffffff",
  appBorderColor: "#dde1e6",
  appBorderRadius: 8,
  textColor: "#141d27",
  textMutedColor: "#525e6c",
  barTextColor: "#525e6c",
  barHoverColor: "#a83c03",
  barSelectedColor: "#a83c03",
  barBg: "#ffffff",
  inputBg: "#ffffff",
  inputBorder: "#848e9b",
  inputTextColor: "#141d27",
  inputBorderRadius: 8,
});
