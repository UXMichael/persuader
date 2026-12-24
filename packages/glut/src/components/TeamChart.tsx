import type { ReactNode } from "react";
import { classes } from "../classes.ts";

/** Something an agent has, such as a server with the number of its tools. */
export interface TeamChartTag {
  label: string;
  /** Tells apart tags with the same label. */
  id?: string;
  count?: number;
  /** What is wrong with it, in words; the color only repeats it. */
  problem?: string;
}

/** One kind of things an agent has, for example its tools. */
export interface TeamChartFact {
  label: string;
  /** What it has of its own. */
  tags: readonly TeamChartTag[];
  /** What it shares with others, or that there is nothing. */
  note?: string;
}

export interface TeamChartAgent {
  id: string;
  name: string;
  /** Its role, for example a `Badge`. */
  badge?: ReactNode;
  /** One line about how it works, such as its model. */
  detail?: string;
  /** Its instructions; cut off after a few lines. */
  text?: string;
  facts?: readonly TeamChartFact[];
}

export interface TeamChartProps {
  /** Names the chart for screen readers. */
  label: string;
  lead: TeamChartAgent;
  members: readonly TeamChartAgent[];
  /** The agent whose details are shown next to the chart. */
  value: string | null;
  onChange: (value: string) => void;
}

function Agent(props: { agent: TeamChartAgent; lead?: boolean; selected: boolean; onSelect: () => void }) {
  const { agent, lead, selected, onSelect } = props;
  return (
    <div className={classes("g-team__agent", lead && "g-team__agent--lead", selected && "g-team__agent--selected")}>
      <div className="g-team__head">
        {/* The button covers the whole card. */}
        <button type="button" className="g-team__name" aria-pressed={selected} onClick={onSelect}>
          {agent.name}
        </button>
        {agent.badge}
        {agent.detail && <span className="g-team__detail">{agent.detail}</span>}
      </div>
      {agent.text && <p className="g-team__text">{agent.text}</p>}
      {agent.facts && agent.facts.length > 0 && (
        <dl className="g-team__facts">
          {agent.facts.map((fact) => (
            <div key={fact.label}>
              <dt>{fact.label}</dt>
              {fact.tags.length > 0 && (
                <dd className="g-team__tags">
                  {fact.tags.map((tag) => (
                    <span
                      key={tag.id ?? tag.label}
                      className={classes("g-team__tag", tag.problem !== undefined && "g-team__tag--problem")}
                    >
                      <span className="g-team__tag-name" title={tag.label}>
                        {tag.label}
                      </span>
                      {tag.count !== undefined && <> <span className="g-team__count">{tag.count}</span></>}
                      {tag.problem && <> <span>{tag.problem}</span></>}
                    </span>
                  ))}
                </dd>
              )}
              {fact.note && <dd className="g-team__note">{fact.note}</dd>}
            </div>
          ))}
        </dl>
      )}
    </div>
  );
}

/** Who leads a team, who works in it, and what each agent knows and can use. */
export function TeamChart({ label, lead, members, value, onChange }: TeamChartProps) {
  const card = (agent: TeamChartAgent, isLead = false) => (
    <Agent agent={agent} lead={isLead} selected={agent.id === value} onSelect={() => onChange(agent.id)} />
  );
  return (
    <ul className="g-team" aria-label={label}>
      <li>
        {card(lead, true)}
        {members.length > 0 && (
          <ul className="g-team__members">
            {members.map((member) => (
              <li key={member.id}>{card(member)}</li>
            ))}
          </ul>
        )}
      </li>
    </ul>
  );
}
