// Tokens and costs: below each answer, and for the session below the message field.
// The overview of all sessions is in UsageView.tsx.
import { Meter } from "@uxmichael/glut";
import type { Usage } from "./api";
import { formatNumber, t, useTexts } from "./i18n";

export const short = (value: number) => formatNumber(value, { notation: "compact", maximumFractionDigits: 1 });
export const exact = (value: number) => formatNumber(value);

const usd = (cost: number, digits: number) =>
  formatNumber(cost, {
    style: "currency",
    currency: "USD",
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  });

export function dollars(cost: number): string {
  if (cost > 0 && cost < 0.0001) return t("usage:under", { cost: usd(0.0001, 4) });
  return usd(cost, cost > 0 && cost < 0.1 ? 4 : 2);
}

/** "at least" when some requests have no price; null when none has one. */
export function costs({ cost, unpriced }: Usage): string | null {
  if (cost === null) return null;
  return unpriced > 0 ? t("usage:atLeast", { cost: dollars(cost) }) : dollars(cost);
}

export const requestCount = (count: number) => t("usage:requestCount", { count, number: exact(count) });

function summary(usage: Usage): string {
  const numbers = { input: short(usage.promptTokens), output: short(usage.completionTokens) };
  const tokens =
    usage.estimated > 0 ? t("usage:answer.summaryEstimated", numbers) : t("usage:answer.summary", numbers);
  const cost = costs(usage);
  return cost === null ? tokens : `${tokens} · ${cost}`;
}

/** The numbers behind the summary, one fact per line. */
export function details(usage: Usage): string {
  const { requests, promptTokens, completionTokens, cachedTokens, cost, unpriced, estimated } = usage;
  return [
    t("usage:answer.requests", { requests: requestCount(requests) }),
    t("usage:answer.in", { tokens: exact(promptTokens), cached: exact(cachedTokens) }),
    t("usage:answer.out", { tokens: exact(completionTokens) }),
    ...(estimated > 0 ? [t("usage:answer.estimated", { count: estimated, number: exact(estimated) })] : []),
    ...(cost !== null ? [t("usage:answer.costs")] : []),
    ...(unpriced > 0 ? [t("usage:answer.unpriced", { count: unpriced, number: exact(unpriced) })] : []),
  ].join("\n");
}

export const AnswerUsage = ({ usage }: { usage: Usage }) => (
  <p className="usage" title={details(usage)}>
    {summary(usage)}
  </p>
);

const WARN_AT = 0.75;
const FULL_AT = 0.9;

export function SessionUsage(props: {
  usage: Usage | null;
  context: { used: number; size: number } | null;
}) {
  const t = useTexts();
  const { usage, context } = props;
  if (!usage && !context) return null;
  const share = context ? context.used / context.size : 0;
  const level = share > 1 ? "over" : share >= FULL_AT ? "full" : share >= WARN_AT ? "filling" : "normal";
  return (
    <div className="session-usage">
      {context && (
        <Meter
          label={t("usage:context.label")}
          value={context.used}
          max={context.size}
          text={t(`usage:context.${level}`, { share: Math.round(share * 100), size: short(context.size) })}
          warnAt={WARN_AT}
          dangerAt={FULL_AT}
          title={t("usage:context.hint", { used: exact(context.used), size: exact(context.size) })}
        />
      )}
      {usage && (
        <span className="usage" title={details(usage)}>
          {t("usage:answer.session", { summary: summary(usage) })}
        </span>
      )}
    </div>
  );
}
