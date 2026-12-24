import type { ReactNode } from "react";

/** A line icon in the style of Glut: 20 px, round ends, in the color of the text. */
export function Icon({ children, strokeWidth = 1.5 }: { children: ReactNode; strokeWidth?: number }) {
  return (
    <svg
      viewBox="0 0 20 20"
      width="20"
      height="20"
      fill="none"
      stroke="currentColor"
      strokeWidth={strokeWidth}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

/** A star, for favorites. */
export function StarIcon() {
  return (
    <Icon>
      <path d="M10 2.8l2.2 4.5 5 .7-3.6 3.5.9 4.9-4.5-2.3-4.5 2.3.9-4.9L2.8 8l5-.7z" />
    </Icon>
  );
}

/** A bin, for deleting. */
export function TrashIcon() {
  return (
    <Icon>
      <path d="M3.5 5.5h13M8 5.5V3.5h4v2M5 5.5l.8 11h8.4l.8-11M8.4 8.8v4.6M11.6 8.8v4.6" />
    </Icon>
  );
}
