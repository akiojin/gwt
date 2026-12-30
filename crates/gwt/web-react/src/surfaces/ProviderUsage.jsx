import { dateAndClock } from "../../../web/time-format.js";
import { RollingNumber } from "../components/RollingNumber.jsx";
import { useShownChange } from "../hosts/useShownChange.js";
import { forecastText } from "./usage-forecast.js";
import { say, said } from "../../../web/say.js";
const USAGE_WINDOW_LABEL = {
  five_hour: say`5-hour`,
  weekly: say`Weekly`,
  opus_weekly: say`Opus weekly`,
  sonnet_weekly: say`Sonnet weekly`,
  fable_weekly: say`Fable weekly`,
  code_review_weekly: say`Code review weekly`,
};

// Issue #3860 — a window's reported length in minutes, when it is a
// finite positive number; otherwise null.
function usageWindowMinutes(w) {
  const minutes = Number(w && w.window_minutes);
  return Number.isFinite(minutes) && minutes > 0 ? Math.round(minutes) : null;
}

// "1-day" / "5-hour" / "90-minute" style length for labels.
function usageWindowLengthShort(minutes) {
  if (minutes % 1440 === 0) return say`${minutes / 1440}-day`;
  if (minutes % 60 === 0) return say`${minutes / 60}-hour`;
  return say`${minutes}-minute`;
}

// "7 days" / "5 hours" / "90 minutes" style length for tooltips.
function usageWindowLengthLong(minutes) {
  const days = minutes / 1440, hours = minutes / 60;
  if (Number.isInteger(days)) return days === 1 ? say`1 day` : say`${days} days`;
  if (Number.isInteger(hours)) return hours === 1 ? say`1 hour` : say`${hours} hours`;
  return minutes === 1 ? say`1 minute` : say`${minutes} minutes`;
}

// Row label for one window. Known kinds keep their fixed label; an
// `unknown` kind (length missing or unrecognized upstream) is shown as
// such, with the reported length when there is one, instead of being
// forced into a known window or dropped.
function usageWindowLabel(w) {
  const known = USAGE_WINDOW_LABEL[w.kind];
  if (known) return known;
  if (w.kind !== "unknown") return w.kind;
  const minutes = usageWindowMinutes(w);
  return minutes == null ? say`Unknown` : say`Unknown (${usageWindowLengthShort(minutes)})`;
}

function usageStateReason(state) {
  if (!state) return "";
  switch (state.kind) {
    case "disabled":
      return say`Usage collection is off`;
    case "no_data":
      return say`No data yet`;
    case "unavailable":
      return state.reason ? say`Unavailable — ${said(state.reason)}` : say`Unavailable`;
    case "unknown":
      return state.reason ? say`Usage unknown (${said(state.reason)})` : say`Usage unknown`;
    case "stale":
      return say`stale ${Math.round((state.age_secs || 0) / 60)}m`;
    default:
      return "";
  }
}


function usageFmtTokens(n) {
  if (n == null) return "—";
  if (n >= 1000000) return `${(n / 1000000).toFixed(1)}M`;
  if (n >= 1000) return `${Math.round(n / 1000)}k`;
  return String(n);
}

function consumptionTotal(b) {
  if (!b) return 0;
  return (b.input || 0) + (b.output || 0) + (b.cached || 0);
}

const usageFmtResetShort = iso => iso ? dateAndClock(iso) : "";
function usageSessionSeverity(left) {
  if (left <= 10) return "danger";
  if (left <= 25) return "warning";
  return "normal";
}


function UsageRow({ label, minutes, percent, limit, credits, detail, forecast }) {
  const ahead = forecastText(forecast);
  const width = Math.max(0, Math.min(100, percent));
  const severity = limit || width >= 95 ? "danger" : width >= 80 ? "warning" : "normal";
  const moves = useShownChange(Math.round(width));
  return (
    <div className="op-usage-win" data-usage-credits={credits}>
      <span className="op-usage-win__lbl" data-window-minutes={minutes}
        title={minutes == null ? undefined : say`Window length: ${usageWindowLengthLong(minutes)}`}>{label}</span>
      {percent == null ? <span className="op-usage-win__bar" /> : (
        <div className="op-usage-bar op-usage-win__bar">
          <div className="op-usage-bar__fill" style={{ width: `${Math.round(width)}%` }} data-severity={severity} data-at-once={!moves || undefined} />
        </div>
      )}
      <span className="op-usage-win__pct">{percent == null ? "—" : <><RollingNumber value={Math.round(percent)} />%</>}</span>
      <span className="op-usage-win__reset">{detail}</span>
      {ahead ? <span className="op-usage-win__forecast" data-forecast={forecast.kind}>{ahead}</span> : null}
    </div>
  );
}

export function UsageWindow({ window: w, limit }) {
  const raw = w.used_percent;
  const number = typeof raw === "number" || (typeof raw === "string" && raw.trim() !== "") ? Number(raw) : NaN;
  const percent = Number.isFinite(number) ? Math.max(0, Math.min(100, number)) : null;
  return <UsageRow label={usageWindowLabel(w)} minutes={usageWindowMinutes(w)} percent={percent}
    limit={limit && !["fable_weekly", "opus_weekly"].includes(w.kind)}
    detail={w.resets_at ? `↻ ${usageFmtResetShort(w.resets_at)}` : ""} forecast={w.forecast} />;
}

// Claude Code gives amounts in the smallest unit of their currency: cents for
// USD, whole yen for JPY. Without a currency, how much it is cannot be told.
// The digits are those of ISO 4217: what Intl says differs between browsers.
const WHOLE_CURRENCIES = "BIF CLP DJF GNF ISK JPY KMF KRW PYG RWF UGX VND VUV XAF XOF XPF".split(" ");
const THOUSANDTHS_CURRENCIES = "BHD IQD JOD KWD LYD OMR TND".split(" ");

function usageAmount(value, currency) {
  if (!Number.isFinite(value) || !/^[A-Za-z]{3}$/.test(currency || "")) return "—";
  const code = currency.toUpperCase();
  const digits = WHOLE_CURRENCIES.includes(code) ? 0 : THOUSANDTHS_CURRENCIES.includes(code) ? 3 : 2;
  return (value / 10 ** digits).toFixed(digits);
}

function UsageCredits({ extra }) {
  const values = [extra.used_credits, extra.monthly_limit]
    .map(value => usageAmount(value, extra.currency)).join(" / ");
  return <UsageRow credits label={say`Usage credits`} percent={Number.isFinite(extra.utilization) ? extra.utilization : null}
    detail={extra.currency ? `${values} ${extra.currency}` : values} />;
}

export function Consumption({ data }) {
  const days = Array.isArray(data.days) ? data.days : [];
  const totals = days.map(day => consumptionTotal(day.breakdown));
  const max = Math.max(1, ...totals);
  return (
    <div className="op-usage-card__cons">
      <div className="op-usage-cgrid">
        <span className="op-usage-cgrid__hdr">{say`tokens`}</span>
        {[say`in##tokens`, say`out##tokens`, say`cached`].map(label => <span key={label} className="op-usage-cgrid__colh">{label}</span>)}
        {[[say`Today`, data.today], [say`Week`, data.this_week]].flatMap(([label, values]) => [
          <span key={label} className="op-usage-cgrid__rowh">{label}</span>,
          ...["input", "output", "cached"].map(field => (
            <span key={label + field} className="op-usage-cgrid__num">{usageFmtTokens(values?.[field] || 0)}{data.partial ? "+" : ""}</span>
          )),
        ])}
      </div>
      {days.length > 0 && (
        <div className="op-usage-chart">
          {days.map((day, i) => (
            <div key={i} className="op-usage-chart__col" data-today={i === days.length - 1 || undefined}>
              <div className="op-usage-chart__bar" style={{ height: `${Math.max(2, Math.round(totals[i] / max * 100))}%` }}
                title={say`${day.date}: ${usageFmtTokens(totals[i])} tokens`} />
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function ContextLeft({ session, reason, left }) {
  let text = "—";
  let title = say`Context limit unknown for this model`;
  let severity;
  if (session.eligible === false) {
    text = say`n/a`;
    title = say`Not on the subscription quota (API-key backend or unsupported agent)`;
  } else if (reason) {
    text = reason;
    title = undefined;
  } else if (left != null) {
    const bounded = Math.max(0, Math.min(100, left));
    text = say`${Math.round(bounded)}% left`;
    severity = usageSessionSeverity(bounded);
    const { context_used_tokens: used, context_limit_tokens: limit } = session;
    title = used != null && limit != null
      ? say`Context remaining (approx.): ${usageFmtTokens(used)} / ${usageFmtTokens(limit)} used`
      : say`Context remaining (approx.)`;
  }
  return <span className="op-usage-sess__ctx" title={title} data-severity={severity}>{text}</span>;
}

function SessionRow({ session: s, name, left }) {
  const reason = usageStateReason(s.state);
  const title = reason || say`Total tokens: in ${usageFmtTokens(s.input_tokens || 0)} · out ${usageFmtTokens(s.output_tokens || 0)}`;
  return (
    <div className="op-usage-sess__row" data-session-id={s.session_id || ""} data-eligible={s.eligible !== false}
      data-limit={s.limit_reached || undefined}>
      <span className="op-usage-sess__name" title={s.session_id || ""}>{name}</span>
      <span className="op-usage-sess__model">{s.model || ""}</span>
      <span className="op-usage-sess__tokens" title={title}>{reason ? "—" : usageFmtTokens(s.total_tokens)}</span>
      <ContextLeft session={s} reason={reason} left={left} />
    </div>
  );
}

function creditBalance(credits, rate) {
  const format = n => n.toLocaleString("en-US", { maximumFractionDigits: 2 });
  const known = Number.isFinite(credits.balance) && credits.balance >= 0;
  const amount = credits.unlimited ? say`unlimited` : say`${known ? format(credits.balance) : "—"} credits`;
  return say`Balance: ${amount}` + (Number.isFinite(rate) ? ` · ${say`${format(rate)} credits/hour (observed)`}` : "");
}

export function ProviderUsage({ account, descriptor, creditRate, consumption, sessions = [], sessionCount = 0 }) {
  if (!account) return null;
  const { credits, extra_usage: extra } = account;
  const windows = account.windows || [];
  const readable = ["ok", "stale"].includes(account.state?.kind);
  const full = readable && windows.some(w => ["five_hour", "weekly"].includes(w.kind) && Number(w.used_percent) >= 100);
  const usingCredits = full && credits?.has_credits === true;
  const limit = !usingCredits && (account.limit_reached || (full && credits?.has_credits === false));
  const reason = usageStateReason(account.state);
  const hidden = sessionCount - sessions.length;
  return (
    <div className="op-usage-card" data-provider={account.provider}>
      <div className="op-usage-card__head">
        <span className="op-usage-card__icon">{descriptor?.short_label || "⬡"}</span>
        <span className="op-usage-card__name">{descriptor?.display_name || account.provider}</span>
        {account.plan && <span className="op-usage-card__plan">{account.plan}</span>}
        {usingCredits && <span className="op-usage-card__plan">{say`Using credits`}</span>}
        {limit && <span className="op-usage-card__limit">{say`Limit reached`}</span>}
      </div>
      {account.account_label && <div className="op-usage-card__account">{say`Account: ${account.account_label}`}</div>}
      {windows.length > 0 && <div className="op-usage-wins">
        {windows.map((w, i) => <UsageWindow key={i} window={w} limit={limit} />)}
      </div>}
      {reason && <div className="op-usage-card__reason">{reason}</div>}
      {extra?.is_enabled === true && <UsageCredits extra={extra} />}
      {credits && readable && <div className="op-usage-card__account" data-codex-credits="true">
        {creditBalance(credits, creditRate)}
      </div>}
      {consumption && <Consumption data={consumption} />}
      {sessionCount > 0 && <div className="op-usage-sess">
        <div className="op-usage-sess__head">{say`Sessions (${sessionCount})`}</div>
        {sessions.map((row, i) => <SessionRow key={row.session.session_id || i} {...row} />)}
        {hidden > 0 && <div className="op-usage-sess__more">{hidden === 1 ? say`+1 more session` : say`+${hidden} more sessions`}</div>}
      </div>}
    </div>
  );
}
