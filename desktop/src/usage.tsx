// Tokens and costs: below each answer, and for the session below the message field.
// The overview of all sessions is in UsageView.tsx.
import { Meter } from "@uxmichael/glut";
import type { Usage } from "./api";

export const short = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });
export const exact = new Intl.NumberFormat("en");

export function dollars(cost: number): string {
  if (cost > 0 && cost < 0.0001) return "under $0.0001";
  return `$${cost.toFixed(cost > 0 && cost < 0.1 ? 4 : 2)}`;
}

function summary({ promptTokens, completionTokens, cost, unpriced, estimated }: Usage): string {
  const about = estimated > 0 ? "about " : "";
  const tokens = `${about}${short.format(promptTokens)} tokens in, ${short.format(completionTokens)} out`;
  if (cost === null) return tokens;
  return `${tokens} · ${unpriced > 0 ? "at least " : ""}${dollars(cost)}`;
}

/** The numbers behind the summary, one fact per line. */
export function details(usage: Usage): string {
  const { requests, promptTokens, completionTokens, cachedTokens, cost, unpriced, estimated } = usage;
  const used = (count: number) => (count === 1 ? "1 request" : `${count} requests`);
  return [
    `${used(requests)}, including commit messages, summaries and team members`,
    `In: ${exact.format(promptTokens)} tokens, ${exact.format(cachedTokens)} of them from the provider's cache`,
    `Out: ${exact.format(completionTokens)} tokens`,
    ...(estimated > 0 ? [`The server did not report the tokens of ${used(estimated)}; they are estimated`] : []),
    ...(cost !== null ? ["Costs are estimated from the prices on the page “Models”"] : []),
    ...(unpriced > 0
      ? [`${used(unpriced)} used a model without a known price. You can enter it on the page “Models”`]
      : []),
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
  const { usage, context } = props;
  if (!usage && !context) return null;
  const share = context ? context.used / context.size : 0;
  const warning =
    share > 1 ? ", over the limit" : share >= FULL_AT ? ", almost full" : share >= WARN_AT ? ", filling up" : "";
  return (
    <div className="session-usage">
      {context && (
        <Meter
          label="Context"
          value={context.used}
          max={context.size}
          text={`${Math.round(share * 100)}% of ${short.format(context.size)}${warning}`}
          warnAt={WARN_AT}
          dangerAt={FULL_AT}
          title={`${exact.format(context.used)} of ${exact.format(context.size)} tokens of the context window.\nIf it gets full, persuader shortens and summarizes the earlier chat.`}
        />
      )}
      {usage && (
        <span className="usage" title={details(usage)}>
          Session: {summary(usage)}
        </span>
      )}
    </div>
  );
}
