import type { ReactNode } from "react";

export interface Choice<Value extends string | number> {
  value: Value;
  label: ReactNode;
}

export interface SegmentProps<Value extends string | number> {
  /** Names the group for screen readers. */
  label: string;
  options: readonly Choice<Value>[];
  value: Value;
  onChange: (value: Value) => void;
}

/** Switches between two to four views. */
export function Segment<Value extends string | number>(props: SegmentProps<Value>) {
  const { label, options, value, onChange } = props;
  return (
    <div className="g-segment" role="group" aria-label={label}>
      {options.map((option) => (
        <button
          type="button"
          key={option.value}
          aria-pressed={option.value === value}
          onClick={() => onChange(option.value)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}
