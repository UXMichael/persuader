import type { ReactNode } from "react";
import type { Choice } from "./Segment.tsx";

export interface NavBarItem<Value extends string | number> extends Choice<Value> {
  /** An area with an address of its own becomes a link. */
  href?: string;
}

export interface NavBarProps<Value extends string | number> {
  /** The name of the application. */
  brand: ReactNode;
  /** Names the navigation for screen readers. */
  label: string;
  items?: readonly NavBarItem<Value>[];
  /** The current area. */
  value?: Value | null;
  /** For items without `href`. */
  onChange?: (value: Value) => void;
  /** More content to the right of the items. */
  children?: ReactNode;
}

/** The bar at the top, with the name of the application and its areas. */
export function NavBar<Value extends string | number>(props: NavBarProps<Value>) {
  const { brand, label, items = [], value, onChange, children } = props;
  return (
    <header className="g-nav">
      <span className="g-nav__brand">{brand}</span>
      {items.length > 0 && (
        <nav className="g-nav__links" aria-label={label}>
          {items.map((item) => {
            const current = item.value === value ? "page" : undefined;
            return item.href === undefined ? (
              <button
                type="button"
                key={item.value}
                className="g-nav__link"
                aria-current={current}
                onClick={() => onChange?.(item.value)}
              >
                {item.label}
              </button>
            ) : (
              <a key={item.value} href={item.href} aria-current={current}>
                {item.label}
              </a>
            );
          })}
        </nav>
      )}
      {children}
    </header>
  );
}

export interface SideNavItem<Value extends string | number> extends Choice<Value> {
  /** How many mistakes the section has; shown when there are any. */
  errors?: number;
}

export interface SideNavProps<Value extends string | number> {
  items: readonly SideNavItem<Value>[];
  /** The current section; null when none is, for example while searching. */
  value: Value | null;
  onChange: (value: Value) => void;
  /** Reads the number of mistakes aloud. */
  errorLabel?: (count: number) => string;
}

/** The sections of an area. Put it into a `<nav>` with a name. */
export function SideNav<Value extends string | number>(props: SideNavProps<Value>) {
  const { items, value, onChange } = props;
  const errorLabel = props.errorLabel ?? ((count) => (count === 1 ? "1 error" : `${count} errors`));
  return (
    <ul className="g-sidenav">
      {items.map((item) => (
        <li key={item.value}>
          <button
            type="button"
            aria-current={item.value === value ? "page" : undefined}
            onClick={() => onChange(item.value)}
          >
            {item.label}
            {!!item.errors && (
              <span className="g-count" role="img" aria-label={errorLabel(item.errors)}>
                {item.errors}
              </span>
            )}
          </button>
        </li>
      ))}
    </ul>
  );
}
