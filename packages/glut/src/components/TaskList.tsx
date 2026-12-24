import { useId, type ReactNode } from "react";
import { classes } from "../classes.ts";

export interface TaskState {
  /** The state as a word; the dot next to it only repeats it in color. */
  label: string;
  /** Without a tone the dot is neutral. */
  tone?: "ok" | "warn" | "danger" | "info";
}

export interface TaskListItem {
  value: string;
  label: string;
  /** What tells tasks apart, for example a branch. */
  detail?: string;
  state?: TaskState;
  /** Small ghost buttons at the end of the entry. */
  actions?: ReactNode;
}

export interface TaskListGroup {
  id: string;
  title: string;
  /** A tooltip, for example the whole path. */
  detail?: string;
  /** Buttons next to the title. */
  actions?: ReactNode;
  items: readonly TaskListItem[];
}

export interface TaskListProps {
  /** Names the list for screen readers. */
  label: string;
  groups: readonly TaskListGroup[];
  /** The task in front. */
  value: string | null;
  onChange: (value: string) => void;
}

/** Work that goes on at the same time, by project, with the state of each task. */
export function TaskList({ label, groups, value, onChange }: TaskListProps) {
  const id = useId();
  return (
    <nav className="g-tasks" aria-label={label}>
      {groups.map((group, index) => (
        <section key={group.id} className="g-tasks__group" aria-labelledby={`${id}-${index}`}>
          <div className="g-tasks__head">
            <h2 className="g-tasks__title" id={`${id}-${index}`} title={group.detail}>
              {group.title}
            </h2>
            {group.actions}
          </div>
          <ul>
            {group.items.map((item) => (
              <li key={item.value} className="g-tasks__item">
                <button
                  type="button"
                  className="g-tasks__task"
                  aria-current={item.value === value || undefined}
                  onClick={() => onChange(item.value)}
                >
                  <span className="g-tasks__name" title={item.label}>
                    {item.label}
                  </span>{" "}
                  {(item.state || item.detail) && (
                    <span className="g-tasks__detail">
                      {item.state && (
                        <span
                          className={classes(
                            "g-tasks__state",
                            item.state.tone && `g-tasks__state--${item.state.tone}`,
                          )}
                        >
                          {item.state.label}
                        </span>
                      )}
                      {item.state && item.detail && " "}
                      {item.detail && (
                        <span className="g-tasks__more" title={item.detail}>
                          {item.detail}
                        </span>
                      )}
                    </span>
                  )}
                </button>
                {item.actions}
              </li>
            ))}
          </ul>
        </section>
      ))}
    </nav>
  );
}
