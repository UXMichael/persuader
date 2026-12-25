import { useId, type ComponentProps, type ReactNode } from "react";
import { classes } from "../classes.ts";
import { Icon } from "./Icon.tsx";

/** What connects a control to its label, hint and error. */
export interface ControlProps {
  id: string;
  "aria-describedby": string | undefined;
  "aria-invalid": true | undefined;
}

export interface FieldProps {
  label: ReactNode;
  hint?: ReactNode;
  /** What is wrong; replaces the hint. */
  error?: ReactNode;
  /** Reads the hint or error aloud when it changes. */
  live?: boolean;
  /** Renders the control; pass the props on to it. */
  children: (control: ControlProps) => ReactNode;
}

export interface FieldErrorProps extends ComponentProps<"span"> {
  /** The element that `aria-describedby` of the control names. */
  id: string;
}

/** What is wrong with a control, for forms that lay out their fields themselves. */
export function FieldError({ className, children, ...props }: FieldErrorProps) {
  return (
    <span className={classes("g-error", className)} {...props}>
      <Icon>
        <circle cx="10" cy="10" r="7.25" />
        <path d="M10 6.5v4M10 13.4v.1" />
      </Icon>
      <span>{children}</span>
    </span>
  );
}

/** A labelled control with a hint or an error. */
export function Field({ label, hint, error, live, children }: FieldProps) {
  const id = useId();
  const failed = error !== undefined && error !== null && error !== false;
  const text = failed ? error : hint;
  const described = text !== undefined && text !== null;
  return (
    <div className="g-field">
      <label htmlFor={id}>{label}</label>
      {children({
        id,
        "aria-describedby": described ? `${id}-text` : undefined,
        "aria-invalid": failed || undefined,
      })}
      {described &&
        (failed ? (
          <FieldError id={`${id}-text`} role={live ? "status" : undefined}>
            {error}
          </FieldError>
        ) : (
          <span id={`${id}-text`} className="g-hint" role={live ? "status" : undefined}>
            {hint}
          </span>
        ))}
    </div>
  );
}

export interface InputProps extends ComponentProps<"input"> {
  /** For codes and source text. */
  code?: boolean;
  /** As high as a small button, for toolbars and above lists. */
  small?: boolean;
}

/** One line of text. */
export function Input({ code, small, className, ...props }: InputProps) {
  return (
    <input
      className={classes("g-input", small && "g-input--sm", code && "g-code-input", className)}
      {...props}
    />
  );
}

export interface TextareaProps extends ComponentProps<"textarea"> {
  /** For codes and source text. */
  code?: boolean;
}

/** Several lines of text. */
export function Textarea({ code, className, ...props }: TextareaProps) {
  return (
    <textarea className={classes("g-input g-textarea", code && "g-code-input", className)} {...props} />
  );
}

export interface SelectProps extends ComponentProps<"select"> {
  /** As high as a small button, without a border and only as wide as the value, for toolbars. */
  quiet?: boolean;
}

/** A choice from a short list. For longer ones there is `Typeahead`. */
export function Select({ quiet, className, ...props }: SelectProps) {
  return <select className={classes("g-select", quiet && "g-select--quiet", className)} {...props} />;
}

export interface CheckProps extends Omit<ComponentProps<"input">, "type"> {
  /** The label. */
  children: ReactNode;
}

function Check({ type, className, children, ...props }: CheckProps & { type: "checkbox" | "radio" }) {
  return (
    <label className={classes("g-check-label", className)}>
      <input type={type} className="g-check" {...props} />
      {children}
    </label>
  );
}

/** Something that is on or off. */
export const Checkbox = (props: CheckProps) => <Check {...props} type="checkbox" />;

/** One of a few options that are all visible; those with the same `name` exclude each other. */
export const Radio = (props: CheckProps) => <Check {...props} type="radio" />;
