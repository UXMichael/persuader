import { classes } from "../classes.ts";
import { useLabels } from "../labels.ts";

export interface TodoItem {
  text: string;
  status: "pending" | "active" | "done";
}

export interface TodoListLabels {
  pending: string;
  active: string;
  done: string;
  progress: (done: number, total: number) => string;
}

const LABELS: TodoListLabels = {
  pending: "Open",
  active: "In progress",
  done: "Done",
  progress: (done, total) => `${done} of ${total} done`,
};

export interface TodoListProps {
  title: string;
  items: readonly TodoItem[];
  /** Whether all steps are shown at the start. Collapsed, the current one stays visible. */
  defaultOpen?: boolean;
  labels?: Partial<TodoListLabels>;
  className?: string;
}

function Mark({ status }: { status: TodoItem["status"] }) {
  return (
    <svg className={`g-todo__mark g-todo__mark--${status}`} viewBox="0 0 20 20" width="20" height="20" aria-hidden>
      <circle cx="10" cy="10" r="7.25" />
      {status === "done" && <path d="M6.6 10.3l2.4 2.4 4.4-4.9" />}
      {status === "active" && <circle className="g-todo__dot" cx="10" cy="10" r="3" />}
    </svg>
  );
}

/** The steps of a longer task and how far it is. Someone else ticks them off, for example an agent. */
export function TodoList({ title, items, defaultOpen = true, labels, className }: TodoListProps) {
  const text = useLabels("todoList", LABELS, labels);
  const done = items.filter(({ status }) => status === "done").length;
  const current = items.find(({ status }) => status === "active");
  return (
    <details className={classes("g-disclosure g-todo", className)} open={defaultOpen}>
      <summary>
        <span className="g-todo__title">{title}</span>{" "}
        <span className="g-todo__progress">{text.progress(done, items.length)}</span>
        {current && <span className="g-todo__current"> {current.text}</span>}
      </summary>
      <ol className="g-todo__items">
        {items.map((item, index) => (
          <li
            key={index}
            className={`g-todo__item g-todo__item--${item.status}`}
            aria-current={item.status === "active" ? "step" : undefined}
          >
            <Mark status={item.status} />
            <span className="g-visually-hidden">{text[item.status]}: </span>
            <span>{item.text}</span>
          </li>
        ))}
      </ol>
    </details>
  );
}
