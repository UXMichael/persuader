import { useId, type ComponentProps, type ReactNode } from "react";
import { classes } from "../classes.ts";

export interface MeterProps extends Omit<ComponentProps<"div">, "children"> {
  label: ReactNode;
  value: number;
  /** The full size, more than 0. */
  max: number;
  /** The value in words, formatted for the reader. It also says what a warning means. */
  text: string;
  /** Shares of `max` from which the bar changes its color. */
  warnAt?: number;
  dangerAt?: number;
}

/** How full something of a fixed size is, in one line. */
export function Meter(props: MeterProps) {
  const { label, value, max, text, warnAt = 0.75, dangerAt = 0.9, className, ...rest } = props;
  const id = useId();
  const share = max > 0 ? Math.min(1, Math.max(0, value / max)) : 0;
  const tone = share >= dangerAt ? "danger" : share >= warnAt ? "warning" : null;
  return (
    <div className={classes("g-meter", tone && `g-meter--${tone}`, className)} {...rest}>
      <span className="g-meter__label" id={id}>
        {label}
      </span>
      <span
        className="g-meter__track"
        role="meter"
        aria-labelledby={id}
        aria-valuemin={0}
        aria-valuemax={max}
        aria-valuenow={Math.min(max, Math.max(0, value))}
        aria-valuetext={text}
      >
        <span className="g-meter__bar" style={{ width: `${share * 100}%` }} />
      </span>
      <span className="g-meter__text" aria-hidden>
        {text}
      </span>
    </div>
  );
}
