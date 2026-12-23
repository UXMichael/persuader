import { useId, type ComponentProps, type ReactNode } from "react";
import { classes } from "../classes.ts";

/** Things to manage one by one, such as extensions, accounts or devices. */
export function EntryList({ className, ...props }: ComponentProps<"ul">) {
  return <ul className={classes("g-entries", className)} {...props} />;
}

export interface EntryProps extends Omit<ComponentProps<"li">, "title"> {
  title: string;
  /** Next to the title, for example a version. */
  meta?: ReactNode;
  /** The state as one or more `Badge`. */
  badges?: ReactNode;
  description?: ReactNode;
  /** Small buttons. Their names should contain the title. */
  actions?: ReactNode;
  /** Details below, usually a `Disclosure`. */
  children?: ReactNode;
}

export function Entry(props: EntryProps) {
  const { title, meta, badges, description, actions, children, className, ...rest } = props;
  const id = useId();
  return (
    <li className={classes("g-entry", className)} aria-labelledby={id} {...rest}>
      <div className="g-entry__head">
        <div className="g-entry__name">
          <strong className="g-entry__title" id={id}>
            {title}
          </strong>
          {meta && <span className="g-entry__meta">{meta}</span>}
          {badges}
        </div>
        {actions && <div className="g-entry__actions">{actions}</div>}
      </div>
      {description && <p className="g-entry__text">{description}</p>}
      {children && <div className="g-entry__more">{children}</div>}
    </li>
  );
}
