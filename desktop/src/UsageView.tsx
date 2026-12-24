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
import { formatDate, t, useTexts } from "./i18n";
import { costs, dollars, exact, requestCount, short } from "./usage";

const PERIODS = ["week", "month", "year"] as const;
type Measure = "costs" | "tokens";
const MEASURES: Measure[] = ["costs", "tokens"];

const tokens = ({ promptTokens, completionTokens }: Usage) => promptTokens + completionTokens;
/** A dash when no request has a price. */
const costsOrDash = (usage: Usage) => costs(usage) ?? "–";

/** Dates without a time zone: the text names the day itself. */
const date = (options: Intl.DateTimeFormatOptions) => (start: string) =>
  formatDate(new Date(`${start}T00:00:00Z`), { timeZone: "UTC", ...options });
const shortDay = date({ month: "short", day: "numeric" });
const weekday = date({ weekday: "short" });
const longDay = date({ weekday: "short", month: "short", day: "numeric", year: "numeric" });
const shortMonth = date({ month: "short" });
const longMonth = date({ month: "long", year: "numeric" });

const numbers = <Row extends { usage: Usage }>(): Column<Row>[] => [
  { key: "requests", header: t("usage:requests"), numeric: true, cell: ({ usage }) => exact(usage.requests) },
  { key: "in", header: t("usage:tokensIn"), numeric: true, cell: ({ usage }) => exact(usage.promptTokens) },
  { key: "out", header: t("usage:tokensOut"), numeric: true, cell: ({ usage }) => exact(usage.completionTokens) },
  { key: "cost", header: t("usage:costs"), numeric: true, cell: ({ usage }) => costsOrDash(usage) },
];

function Shares({ title, header, shares }: { title: string; header: string; shares: UsageShare[] }) {
  const t = useTexts();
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
          empty={t("usage:empty")}
        />
      </div>
    </Panel>
  );
}

/** `revision` changes when an answer has ended, which adds to the log. */
export function UsageView({ revision }: { revision: number }) {
  const t = useTexts();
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
  const by = byMonth ? "month" : "day";
  const name = byMonth ? longMonth : longDay;
  const tick = byMonth ? shortMonth : shown?.period === "week" ? weekday : shortDay;
  // Without any price the tokens say more.
  const measure = chosen ?? (total && total.cost === null && total.requests > 0 ? "tokens" : "costs");
  const projects = overview?.projects ?? [];
  const known = project === null || projects.some((other) => other.name === project);

  return (
    <main className="usage-view">
      <h2 className="title-2">{t("usage:title")}</h2>
      <p className="page-description">
        {t("usage:intro")}
      </p>
      <div className="row usage-filters">
        <Segment label={t("usage:filter.period")}
          options={PERIODS.map((value) => ({ value, label: t(`usage:filter.${value}`) }))}
          value={period}
          onChange={setPeriod}
        />
        <label className="row">
          {t("usage:filter.project")}
          <Select value={project ?? ""} onChange={(event) => setProject(event.target.value || null)}>
            <option value="">{t("usage:filter.allProjects")}</option>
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
        <Notice kind="danger" title={t("usage:unreadable")}>
          {error}
        </Notice>
      )}
      {overview && total && (
        <>
          <Panel
            small
            title={t(`usage:chart.${measure}.${by}`)}
            actions={
              <Segment
                label={t("usage:filter.measure")}
                small
                options={MEASURES.map((value) => ({ value, label: t(`usage:${value}`) }))}
                value={measure}
                onChange={setChosen}
              />
            }
          >
            <StatGroup>
              <Stat
                small
                label={t("usage:costs")}
                value={costsOrDash(total)}
                note={
                  total.unpriced > 0
                    ? t("usage:withoutPrice", { requests: requestCount(total.unpriced) })
                    : undefined
                }
              />
              <Stat
                small
                label={t("usage:tokensIn")}
                value={short(total.promptTokens)}
                note={total.cachedTokens > 0 ? t("usage:cached", { tokens: short(total.cachedTokens) }) : undefined}
              />
              <Stat small label={t("usage:tokensOut")} value={short(total.completionTokens)} />
              <Stat
                small
                label={t("usage:requests")}
                value={exact(total.requests)}
                note={total.estimated > 0 ? t("usage:estimated", { number: exact(total.estimated) }) : undefined}
              />
            </StatGroup>
            <BarChart
              label={t(`usage:chart.${measure === "costs" ? "costsInDollars" : "tokens"}.${by}`)}
              format={measure === "costs" ? dollars : short}
              empty={
                total.requests === 0
                  ? t("usage:noRequests")
                  : t("usage:noCosts")
              }
              bars={overview.slots.map(({ start, usage }) => ({
                key: start,
                tick: tick(start),
                label: name(start),
                value: measure === "costs" ? (usage.cost ?? 0) : tokens(usage),
                details: [requestCount(usage.requests)],
              }))}
            />
            <Disclosure summary={t(`usage:chart.numbers.${by}`)}>
              <div className="usage-table">
                <DataTable
                  label={t(`usage:chart.usage.${by}`)}
                  columns={[
                    { key: "start", header: t(`usage:${by}`), cell: ({ start }) => name(start) },
                    ...numbers<UsageOverview["slots"][number]>(),
                  ]}
                  rows={overview.slots.filter(({ usage }) => usage.requests > 0).reverse()}
                  rowKey={({ start }) => start}
                  empty={t("usage:empty")}
                />
              </div>
            </Disclosure>
          </Panel>
          <Shares title={t("usage:models")} header={t("usage:model")} shares={overview.models} />
          <Shares title={t("usage:projects")} header={t("usage:folder")} shares={projects} />
          {overview.damaged > 0 && (
            <p className="origin">
              {t("usage:damaged", { count: overview.damaged })}
            </p>
          )}
        </>
      )}
    </main>
  );
}
