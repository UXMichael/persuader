import { useId, type ReactNode } from "react";
import { classes } from "../classes.ts";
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
  collapsed: boolean;
  onToggle: () => void;
  labels?: Partial<SidePanelLabels>;
  /** Stays above the content while that scrolls, for example `Tabs`. */
  toolbar?: ReactNode;
  children: ReactNode;
}

/**
 * A panel at the right edge that collapses to a narrow bar. The content is only
 * hidden then, so it keeps its state.
 */
export function SidePanel({ title, collapsed, onToggle, labels, toolbar, children }: SidePanelProps) {
  const id = useId();
  const text = { ...LABELS, ...labels };
  return (
    <aside className={classes("g-sidepanel", collapsed && "g-sidepanel--collapsed")} aria-label={title}>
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
            <path d={collapsed ? "M12.5 3.75v12.5M8.5 8 6.5 10l2 2" : "M12.5 3.75v12.5M6.5 8l2 2-2 2"} />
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
