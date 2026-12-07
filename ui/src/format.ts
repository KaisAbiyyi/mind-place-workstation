import type { Translator } from "./i18n.ts";
import type { TaskStatus, Warning } from "./types.ts";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** A length of time as people say it: `5 mnt`, `3 jam`, `2 hr 4 jam`. */
export function formatDuration(i18n: Translator, ms: number): string {
  const { t } = i18n;
  const span = Math.max(0, Math.round(ms));
  if (span < MINUTE) {
    return t("time.under1");
  }
  if (span < HOUR) {
    return t("time.min", { n: Math.floor(span / MINUTE) });
  }
  if (span < DAY) {
    const hours = Math.floor(span / HOUR);
    const minutes = Math.floor((span % HOUR) / MINUTE);
    return minutes === 0 || hours >= 10
      ? t("time.hour", { n: hours })
      : t("time.hourMin", { h: hours, m: minutes });
  }
  const days = Math.floor(span / DAY);
  const hours = Math.floor((span % DAY) / HOUR);
  return hours === 0 ? t("time.day", { n: days }) : t("time.dayHour", { d: days, h: hours });
}

/** How long ago something happened. */
export function formatAge(i18n: Translator, since: number, now: number): string {
  const span = now - since;
  return span < MINUTE ? i18n.t("time.now") : i18n.t("time.ago", { age: formatDuration(i18n, span) });
}

export function statusLabel(i18n: Translator, status: TaskStatus): string {
  return i18n.t(`status.${status}`);
}

/** The sentence for a running-long signal, and a short word for the tag. */
export function describeWarning(
  i18n: Translator,
  warning: Warning,
  status: TaskStatus,
): { readonly tag: string; readonly detail: string } {
  const { t } = i18n;
  switch (warning.code) {
    case "stale_heartbeat":
      return {
        tag: t("warn.stale_heartbeat"),
        detail: t("warn.stale_heartbeat.detail", { age: formatDuration(i18n, warning.duration_ms ?? 0) }),
      };
    case "slow_in_status":
      return {
        tag: t("warn.slow_in_status"),
        detail: t("warn.slow_in_status.detail", {
          age: formatDuration(i18n, warning.duration_ms ?? 0),
          status: statusLabel(i18n, status),
          baseline: formatDuration(i18n, warning.baseline_ms ?? 0),
        }),
      };
    case "review_loop":
      return {
        tag: t("warn.review_loop"),
        detail: t("warn.review_loop.detail", { count: warning.count ?? 0 }),
      };
    default:
      return { tag: t("warn.generic"), detail: t("warn.generic.detail") };
  }
}

/** The project part of a CNF key (`project/kind/slug`). */
export function projectOf(key: string): string {
  const cut = key.indexOf("/");
  return cut < 0 ? key : key.slice(0, cut);
}

/** The short code people know a task by: the last part of its key. */
export function codeOf(key: string): string {
  const cut = key.lastIndexOf("/");
  return (cut < 0 ? key : key.slice(cut + 1)).toUpperCase();
}
