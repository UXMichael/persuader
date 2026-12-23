import type { KeyboardEvent, ReactNode } from "react";
import type { Choice } from "./Segment.tsx";

export interface TabItem<Value extends string> extends Choice<Value> {
  /** How many entries are behind the tab; shown when there are any. */
  count?: number;
}

export interface TabsProps<Value extends string> {
  /** Connects the tabs with their `TabPanel`s; unique on the page. */
  id: string;
  /** Names the tabs for screen readers. */
  label: string;
  items: readonly TabItem<Value>[];
  value: Value;
  onChange: (value: Value) => void;
}

const tabId = (tabs: string, value: string) => `${tabs}-tab-${value}`;
const panelId = (tabs: string, value: string) => `${tabs}-panel-${value}`;

/** Different contents that share one place. For views of the same content take `Segment`. */
export function Tabs<Value extends string>({ id, label, items, value, onChange }: TabsProps<Value>) {
  const move = (event: KeyboardEvent) => {
    const index = items.findIndex((item) => item.value === value);
    const target = {
      ArrowLeft: (index - 1 + items.length) % items.length,
      ArrowRight: (index + 1) % items.length,
      Home: 0,
      End: items.length - 1,
    }[event.key];
    const next = target === undefined ? undefined : items[target];
    if (!next) return;
    event.preventDefault();
    onChange(next.value);
    document.getElementById(tabId(id, next.value))?.focus();
  };
  return (
    <div className="g-tabs" role="tablist" aria-label={label} onKeyDown={move}>
      {items.map((item) => (
        <button
          type="button"
          role="tab"
          key={item.value}
          id={tabId(id, item.value)}
          aria-controls={panelId(id, item.value)}
          aria-selected={item.value === value}
          tabIndex={item.value === value ? 0 : -1}
          onClick={() => onChange(item.value)}
        >
          {item.label}
          {!!item.count && (
            <>
              {" "}
              <span className="g-tabs__count">{item.count}</span>
            </>
          )}
        </button>
      ))}
    </div>
  );
}

export interface TabPanelProps {
  /** The `id` of the `Tabs`. */
  tabs: string;
  /** The tab this content belongs to. */
  value: string;
  /** The tab that is chosen. */
  current: string;
  children: ReactNode;
}

/** The content of a tab. It is only hidden behind the others, so it keeps its state. */
export function TabPanel({ tabs, value, current, children }: TabPanelProps) {
  return (
    <div
      className="g-tabpanel"
      role="tabpanel"
      id={panelId(tabs, value)}
      aria-labelledby={tabId(tabs, value)}
      hidden={value !== current}
    >
      {children}
    </div>
  );
}
