// Building blocks of the design system "Glut" as components. Its styles are in
// glut/; the classes start with `g-`.
import type { ComponentProps, ReactNode } from "react";

interface ButtonProps extends ComponentProps<"button"> {
  /** At most one primary button per area. */
  variant?: "primary" | "secondary" | "ghost" | "danger";
  small?: boolean;
}

export function Button({ variant = "secondary", small, className, ...props }: ButtonProps) {
  const classes = ["g-btn", `g-btn--${variant}`, small && "g-btn--sm", className];
  return <button type="button" className={classes.filter(Boolean).join(" ")} {...props} />;
}

const ICONS = {
  info: (
    <>
      <circle cx="10" cy="10" r="8.25" />
      <path d="M10 9v5M10 6.2v.2" />
    </>
  ),
  warn: (
    <>
      <path d="M10 2.8 18 16.8H2z" />
      <path d="M10 8v4M10 14.3v.2" />
    </>
  ),
  danger: (
    <>
      <circle cx="10" cy="10" r="8.25" />
      <path d="m7 7 6 6m0-6-6 6" />
    </>
  ),
};

/** A window with a panel on its right; the arrow shows where the panel will move. */
export function PanelIcon({ collapsed }: { collapsed: boolean }) {
  return (
    <svg
      viewBox="0 0 20 20"
      width="20"
      height="20"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <rect x="2.75" y="3.75" width="14.5" height="12.5" rx="2" />
      <path d={collapsed ? "M12.5 3.75v12.5M8.5 8 6.5 10l2 2" : "M12.5 3.75v12.5M6.5 8l2 2-2 2"} />
    </svg>
  );
}

/** What happened (`title`) and what to do about it. */
export function Notice(props: { kind: keyof typeof ICONS; title: string; children?: ReactNode }) {
  const { kind, title, children } = props;
  return (
    <div className={`g-notice g-notice--${kind}`} role={kind === "danger" ? "alert" : "status"}>
      <svg
        viewBox="0 0 20 20"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        {ICONS[kind]}
      </svg>
      <div>
        <strong>{title}</strong>
        {children}
      </div>
    </div>
  );
}
