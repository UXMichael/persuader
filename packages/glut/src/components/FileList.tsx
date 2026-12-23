import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";

/** Splits a path with `/` into the folder and the name. */
export function splitPath(path: string): [folder: string, name: string] {
  const end = path.lastIndexOf("/") + 1;
  return [path.slice(0, end), path.slice(end)];
}

/** Files or similar entries; the children are `<li>` elements. */
export function FileList({ className, ...props }: ComponentProps<"ul">) {
  return <ul className={classes("g-files", className)} {...props} />;
}

export interface FileNameProps {
  name: ReactNode;
  /** The folder, a date or something else that tells entries apart. */
  detail?: ReactNode;
  /** A tooltip. */
  title?: string;
}

/** The name of an entry and a detail below it. */
export function FileName({ name, detail, title }: FileNameProps) {
  return (
    <>
      <span className="g-files__name" title={title}>
        {name}
      </span>
      {detail && <span className="g-files__path">{detail}</span>}
    </>
  );
}

export interface FileActionsProps {
  /** The size or another short note at the start of the line. */
  size?: ReactNode;
  /** The name, when it is on the same line. */
  name?: ReactNode;
  children?: ReactNode;
}

/** The line of an entry with its size and actions. */
export function FileActions({ name, size, children }: FileActionsProps) {
  return (
    <div className="g-files__row">
      {name}
      {size !== undefined && <span className="g-files__size">{size}</span>}
      {children}
    </div>
  );
}

/** An entry that can be clicked as a whole. */
export function FileOption({ className, ...props }: ComponentProps<"button">) {
  return <button type="button" className={classes("g-files__option", className)} {...props} />;
}
