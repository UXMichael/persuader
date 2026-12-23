import { Icon } from "./Icon.tsx";

export interface StepperProps {
  steps: readonly string[];
  /** The position of the current step, from 0. */
  current: number;
  /** Goes back to an earlier step; later ones cannot be chosen. */
  onSelect: (step: number) => void;
  disabled?: boolean;
}

/** The progress through a form with fixed steps. */
export function Stepper({ steps, current, onSelect, disabled }: StepperProps) {
  return (
    <ol className="g-stepper">
      {steps.map((title, position) => {
        const done = position < current;
        return (
          <li key={title}>
            <button
              type="button"
              className={done ? "done" : undefined}
              aria-current={position === current ? "step" : undefined}
              disabled={position > current || disabled}
              onClick={() => onSelect(position)}
            >
              <span className="g-stepper__mark">
                {done ? (
                  <Icon strokeWidth={2}>
                    <path d="m4.5 10.5 3.5 3.5 7.5-8" />
                  </Icon>
                ) : (
                  position + 1
                )}
              </span>
              <span className="g-stepper__label">{title}</span>
            </button>
          </li>
        );
      })}
    </ol>
  );
}
