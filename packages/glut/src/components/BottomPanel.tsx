import { useId, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import { classes } from "../classes.ts";

export interface BottomPanelProps {
  title: ReactNode;
  /** Next to the title, for example a path. */
  detail?: ReactNode;
  /** Small ghost buttons at the right. */
  actions?: ReactNode;
  /** Pixels at the start; the user changes it at the upper edge. */
  defaultHeight?: number;
  minHeight?: number;
  /** Only hidden, so that the content keeps its state. */
  hidden?: boolean;
  /** Names the upper edge for screen readers. */
  resizeLabel?: string;
  className?: string;
  children: ReactNode;
}

/** Pixels an arrow key moves the edge. */
const STEP = 24;
/** Share of the window it may take. */
const MAX_SHARE = 0.7;

/** A panel below the content, for example with a terminal or a log. */
export function BottomPanel(props: BottomPanelProps) {
  const { title, detail, actions, defaultHeight = 280, minHeight = 120, hidden, className, children } = props;
  const [height, setHeight] = useState(defaultHeight);
  const start = useRef<{ y: number; height: number } | null>(null);
  const id = useId();
  const max = () => Math.max(minHeight, Math.round(window.innerHeight * MAX_SHARE));
  const resize = (next: number) => setHeight(Math.round(Math.min(max(), Math.max(minHeight, next))));

  const onPointerDown = (event: PointerEvent) => {
    start.current = { y: event.clientY, height };
    event.currentTarget.setPointerCapture(event.pointerId);
  };
  const onPointerMove = (event: PointerEvent) => {
    if (start.current) resize(start.current.height + start.current.y - event.clientY);
  };
  const onKeyDown = (event: KeyboardEvent) => {
    const next = {
      ArrowUp: height + STEP,
      ArrowDown: height - STEP,
      Home: minHeight,
      End: max(),
    }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    resize(next);
  };

  return (
    <section className={classes("g-bottompanel", className)} aria-labelledby={id} hidden={hidden} style={{ height }}>
      <div
        className="g-bottompanel__edge"
        role="separator"
        aria-orientation="horizontal"
        aria-label={props.resizeLabel ?? "Height"}
        aria-valuenow={height}
        aria-valuemin={minHeight}
        aria-valuemax={max()}
        tabIndex={0}
        // Dragging selects no text, and the focus stays in the content.
        onMouseDown={(event) => event.preventDefault()}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={() => (start.current = null)}
        onPointerCancel={() => (start.current = null)}
        onKeyDown={onKeyDown}
      />
      <div className="g-bottompanel__head">
        <span className="g-bottompanel__title" id={id}>
          {title}
        </span>
        {detail && <span className="g-bottompanel__detail">{detail}</span>}
        {actions && <span className="g-bottompanel__actions">{actions}</span>}
      </div>
      <div className="g-bottompanel__body">{children}</div>
    </section>
  );
}
