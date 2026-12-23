import type { ReactNode } from "react";
import { Icon } from "./Icon.tsx";

const ICONS = {
  info: (
    <>
      <circle cx="10" cy="10" r="8.25" />
      <path d="M10 9v5M10 6.2v.2" />
    </>
  ),
  ok: (
    <>
      <circle cx="10" cy="10" r="8.25" />
      <path d="m6.5 10.3 2.4 2.4 4.6-5" />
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

export interface NoticeProps {
  kind: keyof typeof ICONS;
  /** What happened. */
  title: string;
  /** What to do about it. */
  children?: ReactNode;
}

/** What happened and what to do about it, in the flow of the page. */
export function Notice({ kind, title, children }: NoticeProps) {
  return (
    <div className={`g-notice g-notice--${kind}`} role={kind === "danger" ? "alert" : "status"}>
      <Icon>{ICONS[kind]}</Icon>
      <div>
        <strong>{title}</strong>
        {children}
      </div>
    </div>
  );
}
