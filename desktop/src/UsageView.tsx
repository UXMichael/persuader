// The page "Usage": tokens and costs of app and terminal by day, model and
// project. The Rust side reads the log and sums it up.
import {
  BarChart,
  DataTable,
  Disclosure,
  Notice,
  Panel,
  Segment,
  Select,
  Stat,
  StatGroup,
  type Column,
} from "@uxmichael/glut";
import { useEffect, useState } from "react";
import { usageOverview, type Usage, type UsageOverview, type UsagePeriod, type UsageShare } from "./api";
import { visible } from "./chat";
import { dollars, exact, short } from "./usage";

const PERIODS = [
  { value: "week", label: "7 days" },
  { value: "month", label: "30 days" },
  { value: "year", label: "12 months" },
] as const;

const MEASURES = [
  { value: "cost", label: "Costs" },
  { value: "tokens", label: "Tokens" },
] as const;
type Measure = (typeof MEASURES)[number]["value"];

const tokens = ({ promptTokens, completionTokens }: Usage) => promptTokens + completionTokens;
const requests = (count: number) => `${exact.format(count)} ${count === 1 ? "request" : "requests"}`;

/** "at least" when some requests have no price; a dash when none has one. */
function costs({ cost, unpriced }: Usage): string {
  if (cost === null) return "–";
  return `${unpriced > 0 ? "at least " : ""}${dollars(cost)}`;
}

/** Dates without a time zone: the text names the day itself. */
const date = (options: Intl.DateTimeFormatOptions) => {
  const format = new Intl.DateTimeFormat("en", { timeZone: "UTC", ...options });
  return (start: string) => format.format(new Date(`${start}T00:00:00Z`));
};
const shortDay = date({ month: "short", day: "numeric" });
const weekday = date({ weekday: "short" });
const longDay = date({ weekday: "short", month: "short", day: "numeric", year: "numeric" });
const shortMonth = date({ month: "short" });
const longMonth = date({ month: "long", year: "numeric" });

const numbers = <Row extends { usage: Usage }>(): Column<Row>[] => [
  { key: "requests", header: "Requests", numeric: true, cell: ({ usage }) => exact.format(usage.requests) },
  { key: "in", header: "Tokens in", numeric: true, cell: ({ usage }) => exact.format(usage.promptTokens) },
  { key: "out", header: "Tokens out", numeric: true, cell: ({ usage }) => exact.format(usage.completionTokens) },
  { key: "cost", header: "Costs", numeric: true, cell: ({ usage }) => costs(usage) },
];

function Shares({ title, header, shares }: { title: string; header: string; shares: UsageShare[] }) {
  return (
    <Panel small title={title}>
      <div className="usage-table">
        <DataTable
          label={title}
          columns={[
            { key: "name", header, cell: ({ name }) => <span className="usage-name">{visible(name)}</span> },
            ...numbers<UsageShare>(),
          ]}
          rows={shares}
          rowKey={({ name }) => name}
          empty="Nothing in this period."
        />
      </div>
    </Panel>
  );
}

/** `revision` changes when an answer has ended, which adds to the log. */
export function UsageView({ revision }: { revision: number }) {
  const [period, setPeriod] = useState<UsagePeriod>("month");
  const [project, setProject] = useState<string | null>(null);
  const [chosen, setChosen] = useState<Measure | null>(null);
  const [shown, setShown] = useState<{ period: UsagePeriod; overview: UsageOverview } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [focused, setFocused] = useState(0);

  useEffect(() => {
    let current = true;
    usageOverview(period, project).then(
      (overview) => {
        if (!current) return;
        setShown({ period, overview });
        setError(null);
      },
      (reason) => current && setError(String(reason)),
    );
    return () => {
      current = false;
    };
  }, [period, project, revision, focused]);
  // The terminal adds to the log, too.
  useEffect(() => {
    const refresh = () => setFocused((count) => count + 1);
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, []);

  const overview = shown?.overview;
  const total = overview?.total;
  const byMonth = shown?.period === "year";
  const name = byMonth ? longMonth : longDay;
  const tick = byMonth ? shortMonth : shown?.period === "week" ? weekday : shortDay;
  // Without any price the tokens say more.
  const measure = chosen ?? (total && total.cost === null && total.requests > 0 ? "tokens" : "cost");
  const projects = overview?.projects ?? [];
  const known = project === null || projects.some((other) => other.name === project);

  return (
    <main className="usage-view">
      <h2 className="title-2">Usage</h2>
      <p className="page-description">
        All requests of the app and the terminal on this computer. Costs are estimated from the prices on
        the page “Models”.
      </p>
      <div className="row usage-filters">
        <Segment label="Period" options={PERIODS} value={period} onChange={setPeriod} />
        <label className="row">
          Project
          <Select value={project ?? ""} onChange={(event) => setProject(event.target.value || null)}>
            <option value="">All projects</option>
            {!known && <option value={project!}>{visible(project!)}</option>}
            {projects.map((other) => (
              <option key={other.name} value={other.name}>
                {visible(other.name)}
              </option>
            ))}
          </Select>
        </label>
      </div>
      {error && (
        <Notice kind="danger" title="Could not read the usage">
          {error}
        </Notice>
      )}
      {overview && total && (
        <>
          <Panel
            small
            title={`${measure === "cost" ? "Costs" : "Tokens"} by ${byMonth ? "month" : "day"}`}
            actions={
              <Segment label="Measure" small options={MEASURES} value={measure} onChange={setChosen} />
            }
          >
            <StatGroup>
              <Stat
                small
                label="Costs"
                value={costs(total)}
                note={total.unpriced > 0 ? `${requests(total.unpriced)} without a known price` : undefined}
              />
              <Stat
                small
                label="Tokens in"
                value={short.format(total.promptTokens)}
                note={total.cachedTokens > 0 ? `${short.format(total.cachedTokens)} from the cache` : undefined}
              />
              <Stat small label="Tokens out" value={short.format(total.completionTokens)} />
              <Stat
                small
                label="Requests"
                value={exact.format(total.requests)}
                note={total.estimated > 0 ? `${exact.format(total.estimated)} with estimated tokens` : undefined}
              />
            </StatGroup>
            <BarChart
              label={`${measure === "cost" ? "Costs in US dollars" : "Tokens"} by ${byMonth ? "month" : "day"}`}
              format={measure === "cost" ? dollars : (value) => short.format(value)}
              empty={
                total.requests === 0
                  ? "No requests in this period."
                  : "No costs are known for this period."
              }
              bars={overview.slots.map(({ start, usage }) => ({
                key: start,
                tick: tick(start),
                label: name(start),
                value: measure === "cost" ? (usage.cost ?? 0) : tokens(usage),
                details: [requests(usage.requests)],
              }))}
            />
            <Disclosure summary={`Numbers by ${byMonth ? "month" : "day"}`}>
              <div className="usage-table">
                <DataTable
                  label={`Usage by ${byMonth ? "month" : "day"}`}
                  columns={[
                    { key: "start", header: byMonth ? "Month" : "Day", cell: ({ start }) => name(start) },
                    ...numbers<UsageOverview["slots"][number]>(),
                  ]}
                  rows={overview.slots.filter(({ usage }) => usage.requests > 0).reverse()}
                  rowKey={({ start }) => start}
                  empty="Nothing in this period."
                />
              </div>
            </Disclosure>
          </Panel>
          <Shares title="Models" header="Model" shares={overview.models} />
          <Shares title="Projects" header="Folder" shares={projects} />
          {overview.damaged > 0 && (
            <p className="origin">
              {overview.damaged === 1 ? "1 line" : `${overview.damaged} lines`} of the log could not be read.
            </p>
          )}
        </>
      )}
    </main>
  );
}
