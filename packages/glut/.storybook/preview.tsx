import { withThemeByDataAttribute } from "@storybook/addon-themes";
import type { Preview } from "@storybook/react-vite";
import "../src/styles/styles.css";
import "../src/styles/fonts.css";
import "./preview.css";

const preview: Preview = {
  tags: ["autodocs"],
  decorators: [
    (Story) => (
      <div className="g-root story">
        <Story />
      </div>
    ),
    withThemeByDataAttribute({
      themes: { light: "light", dark: "dark" },
      defaultTheme: "light",
      attributeName: "data-theme",
    }),
  ],
  parameters: {
    layout: "fullscreen",
    a11y: { test: "error" },
    options: { storySort: { order: ["Foundations", "Actions", "Forms", "Status", "Layout", "Navigation", "Data", "Tools"] } },
  },
};

export default preview;
