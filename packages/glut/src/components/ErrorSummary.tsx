import type { ReactNode } from "react";
import { useLabels } from "../labels.ts";

export interface ErrorSummaryItem<Id extends string | number> {
  id: Id;
  /** The name of the field. */
  label: ReactNode;
}

export interface ErrorSummaryProps<Id extends string | number> {
  /** The fields with mistakes; without any nothing is shown. */
  items: readonly ErrorSummaryItem<Id>[];
  /** Goes to the field. */
  onSelect: (id: Id) => void;
  /** Fields named at once. */
  max?: number;
  labels?: Partial<ErrorSummaryLabels>;
}

export interface ErrorSummaryLabels {
  title: (count: number) => string;
  more: (count: number) => string;
}

const LABELS: ErrorSummaryLabels = {
  title: (count) => (count === 1 ? "1 field needs attention:" : `${count} fields need attention:`),
  more: (count) => `and ${count} more`,
};

/**
 * Leads to the fields with mistakes, for the bar with the save button. What is
 * wrong is written at the field itself.
 */
export function ErrorSummary<Id extends string | number>(props: ErrorSummaryProps<Id>) {
  const { items, onSelect, max = 3 } = props;
  const labels = useLabels("errorSummary", LABELS, props.labels);
  return (
    <div className="g-error-summary" role="status">
      {items.length > 0 && (
        <>
          <span>{labels.title(items.length)}</span>
          {items.slice(0, max).map(({ id, label }) => (
            <button key={id} type="button" onClick={() => onSelect(id)}>
              {label}
            </button>
          ))}
          {items.length > max && <span>{labels.more(items.length - max)}</span>}
        </>
      )}
    </div>
  );
}
