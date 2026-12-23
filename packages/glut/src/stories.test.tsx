// Every story renders, so the examples keep up with the components.
import { composeStories } from "@storybook/react-vite";
import { cleanup, render } from "@testing-library/react";
import type { ComponentType } from "react";
import { afterEach, describe, expect, test, vi } from "vitest";

const files = import.meta.glob<Parameters<typeof composeStories>[0]>("./**/*.stories.tsx", {
  eager: true,
});

// jsdom has no layout, and so nothing that observes it.
vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });

afterEach(cleanup);

describe.each(Object.entries(files))("%s", (_, stories) => {
  test.each(Object.entries<ComponentType>(composeStories(stories)))("%s", (_, Story) => {
    // React reports wrong nesting, missing keys and unknown attributes here.
    const errors = vi.spyOn(console, "error");
    const { container } = render(<Story />);
    expect(container.innerHTML).not.toBe("");
    expect(errors).not.toHaveBeenCalled();
    errors.mockRestore();
  });
});
