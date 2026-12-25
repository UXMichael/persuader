import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { classes } from "../classes.ts";
import { useLabels } from "../labels.ts";
import { Button } from "./Button.tsx";
import { Icon } from "./Icon.tsx";

export interface DrawerLabels {
  close: string;
}

const LABELS: DrawerLabels = { close: "Close" };

export interface DrawerProps {
  title: string;
  /** Next to the title, for example a `Badge`. */
  meta?: ReactNode;
  onClose: () => void;
  children: ReactNode;
  labels?: Partial<DrawerLabels>;
  className?: string;
}

/**
 * Details of a chosen thing at the right edge. What is behind stays usable. Escape closes it,
 * and the focus goes back to where it was. It lies over the nearest positioned element.
 */
export function Drawer({ title, meta, onClose, children, labels, className }: DrawerProps) {
  const text = useLabels("drawer", LABELS, labels);
  const id = useId();
  const drawer = useRef<HTMLElement>(null);
  // Read before a field with `autoFocus` inside takes the focus.
  const [before] = useState(() => document.activeElement);
  useEffect(() => {
    if (!drawer.current?.contains(document.activeElement)) drawer.current?.focus();
    return () => {
      // Not when the user has gone on somewhere else.
      const isLost = document.activeElement === document.body || drawer.current?.contains(document.activeElement);
      if (isLost && before instanceof HTMLElement) before.focus();
    };
  }, [before]);
  return (
    <aside
      ref={drawer}
      className={classes("g-drawer", className)}
      role="dialog"
      aria-labelledby={id}
      tabIndex={-1}
      onKeyDown={(event) => {
        if (event.key === "Escape" && !event.defaultPrevented) onClose();
      }}
    >
      <header className="g-drawer__head">
        <div className="g-drawer__heading">
          {meta && <div className="g-drawer__meta">{meta}</div>}
          <h2 className="g-drawer__title" id={id}>
            {title}
          </h2>
        </div>
        <Button small variant="ghost" aria-label={text.close} title={text.close} onClick={onClose}>
          <Icon>
            <path d="M5.5 5.5l9 9M14.5 5.5l-9 9" />
          </Icon>
        </Button>
      </header>
      <div className="g-drawer__body">{children}</div>
    </aside>
  );
}
