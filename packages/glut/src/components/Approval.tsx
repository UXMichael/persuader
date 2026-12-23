import { useEffect, useState, type ReactNode } from "react";
import { classes } from "../classes.ts";
import { Badge, type BadgeProps } from "./Badge.tsx";
import { Button, type ButtonProps } from "./Button.tsx";

export interface ApprovalAction {
  id: string;
  label: string;
  variant?: ButtonProps["variant"];
}

export interface ApprovalProps {
  /** Names the region for screen readers. */
  label: string;
  title: string;
  /** What kind of decision this is, e.g. "Command". */
  kind?: string;
  tone?: BadgeProps["tone"];
  /** What the decision is about: a command, a diff, arguments. */
  children?: ReactNode;
  /** What an answer covers beyond this question. */
  note?: ReactNode;
  actions: readonly ApprovalAction[];
  onDecide: (id: string) => void;
  /** Something else than an answer, at the end of the row. */
  more?: ReactNode;
  /**
   * Milliseconds until the buttons work. When questions follow each other, a
   * double click must not answer the next one, too.
   */
  delay?: number;
  className?: string;
}

/**
 * Asks for a decision. It takes no focus: a key pressed while typing must not
 * approve anything. Give every question its own `key`.
 */
export function Approval(props: ApprovalProps) {
  const { label, title, kind, tone, children, note, actions, onDecide, more, delay = 500 } = props;
  const [armed, setArmed] = useState(delay === 0);
  useEffect(() => {
    const timer = setTimeout(() => setArmed(true), delay);
    return () => clearTimeout(timer);
  }, [delay]);
  return (
    <section className={classes("g-approval", props.className)} aria-label={label}>
      <div className="g-approval__head" role="alert">
        {kind && <Badge tone={tone}>{kind}</Badge>}
        <h3 className="g-approval__title">{title}</h3>
      </div>
      {children && <div className="g-approval__body">{children}</div>}
      {note && <p className="g-approval__note">{note}</p>}
      <div className="g-approval__actions">
        {actions.map(({ id, label, variant }) => (
          <Button key={id} variant={variant} disabled={!armed} onClick={() => onDecide(id)}>
            {label}
          </Button>
        ))}
        {more && <div className="g-approval__more">{more}</div>}
      </div>
    </section>
  );
}
