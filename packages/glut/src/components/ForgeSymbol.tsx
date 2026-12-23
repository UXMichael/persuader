import { useId, type ComponentProps } from "react";
import { classes } from "../classes.ts";

export interface ForgeSymbolProps extends Omit<ComponentProps<"svg">, "children" | "viewBox"> {
  /** Width and height in pixels. */
  size?: number;
}

/**
 * A sledgehammer that forges hot iron, over and over: the logo of persuader in
 * motion. It moves slower and less for people who prefer reduced motion,
 * but never stops: a still symbol would look as if the program hangs.
 *
 * It is a picture with colors of its own, the same in both themes. The shapes
 * are those of `desktop/app-icon.svg`.
 */
export function ForgeSymbol({ size = 28, className, ...props }: ForgeSymbolProps) {
  // Several symbols on a page must not share the id of the gradient.
  const heat = useId();
  return (
    <svg
      viewBox="16 16 480 480"
      width={size}
      height={size}
      className={classes("g-forge", className)}
      aria-hidden="true"
      {...props}
    >
      <linearGradient id={heat} x1="56" y1="0" x2="456" y2="0" gradientUnits="userSpaceOnUse">
        <stop offset="0" stopColor="#ff7a2b" />
        <stop offset=".36" stopColor="#ffe9a8" />
        <stop offset=".66" stopColor="#ff7a2b" />
        <stop offset="1" stopColor="#b03a06" />
      </linearGradient>
      <rect x="16" y="16" width="480" height="480" rx="108" fill="#141d27" />
      <path
        d="M72 364H400V398C350 398 322 408 318 424H360V456H152V424H194C190 402 128 402 72 364Z"
        fill="#7d8996"
      />
      <rect className="g-forge__iron" x="56" y="312" width="400" height="48" rx="12" fill={`url(#${heat})`} />
      <g transform="rotate(-15 160 306)">
        <g className="g-forge__hammer">
          <rect x="220" y="168" width="256" height="38" rx="19" fill="#d9924f" />
          <path
            d="M160 72H256L270 90V130L258 148V226L270 244V288L256 306H160L146 288V244L158 226V148L146 130V90Z"
            fill="#edf0f3"
          />
          <path d="M158 226H258L270 244V288L256 306H160L146 288V244Z" fill="#a9b3be" />
        </g>
      </g>
      <g className="g-forge__sparks" stroke="#ffc24d" strokeWidth="18" strokeLinecap="round">
        <path d="M118 280L88 252" />
        <path d="M304 262L334 226" />
        <path d="M328 284L374 266" />
      </g>
    </svg>
  );
}
