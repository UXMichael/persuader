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
