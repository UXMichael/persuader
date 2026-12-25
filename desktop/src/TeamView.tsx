// The team at a glance: who leads, and which prompt, tools and documents each
// agent has. persuader works that out (src/team/overview.rs), because only it knows
// which servers are connected.
import {
  Badge,
  Button,
  CodeBlock,
  Disclosure,
  Notice,
  Panel,
  Segment,
  TeamChart,
  type TeamChartAgent,
} from "@uxmichael/glut";
import { useCallback, useEffect, useState } from "react";
import type { Agent } from "./agent";
import { getTeam, type Team, type TeamAgent } from "./api";
import { DEFAULT_TEAM } from "./boards";
import { visible } from "./chat";
import { t, useTexts } from "./i18n";
import { DocumentList } from "./KnowledgeView";

/** Opens the settings at an agent of the team `team`, or at the team; see `Team.name`. */
export type ShowTeamSettings = (team: string, agent?: { name: string; lead: boolean }) => void;

/** Documents named on a card. */
const NAMED = 3;

export function TeamView(props: {
  agent: Agent;
  hidden: boolean;
  onSettings: ShowTeamSettings;
}) {
  const t = useTexts();
  const { agent, hidden, onSettings } = props;
  const { task, status, busy } = agent;
  const ready = status.state === "ready" && status.team;
  const [team, setTeam] = useState<Team | null | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const [teams, setTeams] = useState<string[]>([]);
  /** The team the user looks at; null for the one of the chat. */
  const [wanted, setWanted] = useState<string | null>(null);
  const [chosen, setChosen] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const next = await getTeam(task, wanted);
      setTeam(next.team);
      setTeams(next.teams);
      setError(null);
    } catch (reason) {
      setError(String(reason));
    }
  }, [task, wanted]);
  useEffect(() => {
    if (!ready) setTeam(undefined);
    else if (!hidden && !busy) void load();
  }, [ready, hidden, busy, load]);

  if (status.state !== "ready" || !status.team) {
    return (
      <main hidden={hidden}>
        <p>
          {status.state === "ready"
            ? t("team:tooOld", { version: status.version })
            : t("team:needsAgent")}
        </p>
      </main>
    );
  }

  const shown = team?.name ?? wanted ?? DEFAULT_TEAM;
  const settings = <Button onClick={() => onSettings(shown)}>{t("team:settings")}</Button>;
  const lead = team?.agents.find((member) => member.lead);
  const selected = team?.agents.find((member) => member.name === chosen) ?? lead;
  return (
    <main className="team" hidden={hidden}>
      {error && (
        <Notice kind="danger" title={t("failed")}>
          {error}
        </Notice>
      )}
      {(teams.length > 1 || (teams.length === 1 && !teams.includes(shown))) && (
        <Segment
          label={t("team:choose")}
          options={[...new Set([...(team === null ? [DEFAULT_TEAM] : []), ...teams])].map((name) => ({
            value: name,
            label: name === DEFAULT_TEAM ? t("boards:team.default") : name,
          }))}
          value={shown}
          onChange={(name) => {
            setWanted(name);
            setChosen(null);
          }}
        />
      )}
      {team === undefined && !error && <p className="origin">{busy ? t("team:busy") : t("loading")}</p>}
      {team === null && (
        <Panel title={t("team:none.title")} subtitle={t("team:none.text")}>
          {settings}
        </Panel>
      )}
      {team && lead && selected && (
        <>
          <div className="row team-head">
            <p className="description">{t("team:intro")}</p>
            {settings}
          </div>
          {!team.enabled &&
            (team.name === DEFAULT_TEAM ? (
              <Notice kind="warn" title={t("team:off.title")}>
                {t("team:off.text")}
              </Notice>
            ) : (
              <Notice kind="info" title={t("team:named.title")}>
                {t("team:named.text")}
              </Notice>
            ))}
          {team.enabled && !team.running && (
            <Notice kind="info" title={t("team:waiting.title")}>
              {t("team:waiting.text")}
            </Notice>
          )}
          <div className="team-body">
            <TeamChart
              label={t("team:chart")}
              lead={cardOf(lead, team)}
              members={team.agents.filter((member) => !member.lead).map((member) => cardOf(member, team))}
              value={selected.name}
              onChange={setChosen}
            />
            <Details
              key={selected.name}
              agent={agent}
              hidden={hidden}
              member={selected}
              running={team.running}
              onChanged={load}
              onSettings={() => onSettings(team.name, selected)}
            />
          </div>
        </>
      )}
    </main>
  );
}

/** What an agent shares with the others, for the card. */
function sharedServers({ mcpServers, sharedMcpServers }: TeamAgent) {
  if (!sharedMcpServers) return t("team:servers.onlyOwn");
  const shared = mcpServers.filter((server) => !server.own).map(({ name }) => visible(name));
  return shared.length > 0 ? t("team:shared", { what: shared.join(", ") }) : t("team:servers.noneShared");
}

function sharedDocuments({ sharedDocs }: TeamAgent, count: number) {
  if (!sharedDocs) return t("team:documents.onlyOwn");
  return count > 0
    ? t("team:shared", { what: t("team:documents.count", { count }) })
    : t("team:documents.noneShared");
}

const workingStyle = (member: TeamAgent) =>
  `${visible(member.model)} · ${t(`team:mode.${member.mode === "code" || member.mode === "ask" ? member.mode : "architect"}`)}`;

function cardOf(member: TeamAgent, team: Team): TeamChartAgent {
  const { documents } = member;
  const more = (documents?.length ?? 0) - NAMED;
  return {
    id: member.name,
    name: member.name,
    badge: member.lead && <Badge tone="brand">{t("team:lead")}</Badge>,
    detail: workingStyle(member),
    text: visible(member.prompt),
    facts: [
      {
        label: t("team:servers.title"),
        tags: member.mcpServers
          .filter((server) => server.own)
          .map((server) => ({
            label: visible(server.name),
            count: server.connected ? server.tools.length : undefined,
            problem: team.running && !server.connected ? t("team:servers.failed") : undefined,
          })),
        note: sharedServers(member),
      },
      {
        label: t("team:documents.title"),
        tags: [
          ...(documents ?? []).slice(0, NAMED).map(({ scope, name }) => ({
            label: visible(name),
            id: `${scope}/${name}`,
          })),
          ...(more > 0 ? [{ label: t("team:documents.more", { count: more }), id: "more" }] : []),
        ],
        note: documents === null ? t("knowledge:document.off") : sharedDocuments(member, team.sharedDocuments ?? 0),
      },
    ],
  };
}

/** Everything about one agent; its documents can be changed here. */
function Details(props: {
  agent: Agent;
  hidden: boolean;
  member: TeamAgent;
  /** Whether its servers have been started. */
  running: boolean;
  onChanged: () => Promise<void>;
  onSettings: () => void;
}) {
  const t = useTexts();
  const { agent, hidden, member, running, onChanged, onSettings } = props;
  return (
    <Panel
      small
      className="team-details"
      title={member.name}
      subtitle={workingStyle(member)}
      actions={
        <Button small aria-label={t("editNamed", { name: member.name })} onClick={onSettings}>
          {t("edit")}
        </Button>
      }
    >
      <section>
        <h4>{t("team:prompt")}</h4>
        <CodeBlock wrap>{visible(member.prompt)}</CodeBlock>
      </section>
      <section>
        <h4>{t("team:servers.title")}</h4>
        {member.mcpServers.length === 0 && <p className="origin">{t("team:servers.none")}</p>}
        <div className="entries">
          {member.mcpServers.map((server) => (
            <Disclosure
              key={server.name}
              summary={
                <>
                  {visible(server.name)}{" "}
                  <Badge tone={server.own ? "info" : undefined}>
                    {server.own ? t("team:own") : t("team:sharedBadge")}
                  </Badge>{" "}
                  <span className="origin">
                    {server.connected
                      ? t("team:servers.tools", { count: server.tools.length })
                      : running
                        ? t("team:servers.failed")
                        : t("team:servers.notStarted")}
                  </span>
                </>
              }
            >
              {server.tools.length === 0 ? (
                <p className="origin">
                  {!server.connected && running ? t("team:servers.failedHint") : t("team:servers.noTools")}
                </p>
              ) : (
                <ul className="team-tools">
                  {server.tools.map((tool) => (
                    <li key={tool.name}>
                      <code>{visible(tool.name)}</code>
                      {tool.description && <span className="origin"> {visible(tool.description.split("\n")[0]!)}</span>}
                    </li>
                  ))}
                </ul>
              )}
            </Disclosure>
          ))}
        </div>
        {!member.sharedMcpServers && <p className="origin">{t("team:servers.onlyOwnHint")}</p>}
      </section>
      <section>
        <h4>{t("team:documents.title")}</h4>
        <DocumentList
          task={agent.task}
          active={!hidden}
          busy={agent.busy}
          member={member.id}
          onChanged={onChanged}
        />
        <p className="origin">
          {member.sharedDocs ? t("team:documents.sharedHint") : t("team:documents.onlyOwnHint")}
        </p>
      </section>
    </Panel>
  );
}
