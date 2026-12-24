import { useId, type ReactNode } from "react";
import { classes } from "../classes.ts";
import { useLabels } from "../labels.ts";
import { Button } from "./Button.tsx";
import { Icon } from "./Icon.tsx";

export interface SidePanelLabels {
  toggle: string;
  expand: string;
  collapse: string;
}

const LABELS: SidePanelLabels = {
  toggle: "Side panel",
  expand: "Expand side panel",
  collapse: "Collapse side panel",
};

export interface SidePanelProps {
  title: string;
  /** The edge it is at. */
  side?: "left" | "right";
  collapsed: boolean;
  onToggle: () => void;
  labels?: Partial<SidePanelLabels>;
  /** Stays above the content while that scrolls, for example `Tabs`. */
  toolbar?: ReactNode;
  children: ReactNode;
}

/**
 * A panel at the edge of the window that collapses to a narrow bar. The content is only
 * hidden then, so it keeps its state.
 */
export function SidePanel(props: SidePanelProps) {
  const { title, side = "right", collapsed, onToggle, labels, toolbar, children } = props;
  const left = side === "left";
  const id = useId();
  const text = useLabels("sidePanel", LABELS, labels);
  return (
    <aside
      className={classes(
        "g-sidepanel",
        left && "g-sidepanel--left",
        collapsed && "g-sidepanel--collapsed",
      )}
      aria-label={title}
    >
      <div className="g-sidepanel__head">
        {!collapsed && <span>{title}</span>}
        <Button
          small
          variant="ghost"
          className="g-sidepanel__toggle"
          aria-label={text.toggle}
          aria-expanded={!collapsed}
          aria-controls={id}
          title={collapsed ? text.expand : text.collapse}
          onClick={onToggle}
        >
          <Icon>
            <rect x="2.75" y="3.75" width="14.5" height="12.5" rx="2" />
            <path d={left ? "M7.5 3.75v12.5" : "M12.5 3.75v12.5"} />
            {/* The arrow points to where the edge of the panel goes. */}
            <path
              d={
                left
                  ? collapsed ? "M11.5 8l2 2-2 2" : "M13.5 8l-2 2 2 2"
                  : collapsed ? "M8.5 8l-2 2 2 2" : "M6.5 8l2 2-2 2"
              }
            />
          </Icon>
        </Button>
      </div>
      {toolbar && (
        <div className="g-sidepanel__toolbar" hidden={collapsed}>
          {toolbar}
        </div>
      )}
      <div className="g-sidepanel__body" id={id} hidden={collapsed}>
        {children}
      </div>
    </aside>
  );
}
