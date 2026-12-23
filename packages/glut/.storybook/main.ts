import type { StorybookConfig } from "@storybook/react-vite";

const config: StorybookConfig = {
  stories: ["../src/**/*.stories.tsx"],
  addons: ["@storybook/addon-docs", "@storybook/addon-a11y", "@storybook/addon-themes"],
  framework: "@storybook/react-vite",
  storySorts: [{ order: ["Foundations", "Actions", "Forms", "Status", "Layout", "Navigation", "Data", "Tools"] }],
  core: { disableTelemetry: true },
};

export default config;
