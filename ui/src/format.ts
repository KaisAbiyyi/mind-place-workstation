import type { NeedsYouItem, TaskStatus, Warning } from "./types.ts";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** A length of time as people say it: `5 min`, `3 h`, `2 d 4 h`. */
export function formatDuration(ms: number): string {
  const span = Math.max(0, Math.round(ms));
  if (span < MINUTE) {
    return "under 1 min";
  }
  if (span < HOUR) {
    return `${Math.floor(span / MINUTE)} min`;
  }
  if (span < DAY) {
    const hours = Math.floor(span / HOUR);
    const minutes = Math.floor((span % HOUR) / MINUTE);
    return minutes === 0 || hours >= 10 ? `${hours} h` : `${hours} h ${minutes} min`;
  }
  const days = Math.floor(span / DAY);
  const hours = Math.floor((span % DAY) / HOUR);
  return hours === 0 ? `${days} d` : `${days} d ${hours} h`;
}

/** How long ago something happened. */
export function formatAge(since: number, now: number): string {
  const span = now - since;
  return span < MINUTE ? "just now" : `${formatDuration(span)} ago`;
}

const STATUS_LABELS: Readonly<Record<TaskStatus, string>> = {
  backlog: "Backlog",
  blocked: "Blocked",
  ready: "Ready",
  local_gate: "Local gate",
  owner_gate: "Owner gate",
  claimed: "Claimed",
  in_progress: "In progress",
  review: "In review",
  done: "Done",
};

export function statusLabel(status: TaskStatus): string {
  return STATUS_LABELS[status] ?? status;
}

const KIND_LABELS: Readonly<Record<NeedsYouItem["kind"], string>> = {
  question: "Question",
  review: "Review",
  blocked: "Blocked",
};

export function kindLabel(kind: NeedsYouItem["kind"]): string {
  return KIND_LABELS[kind] ?? kind;
}

/** The sentence for a running-long signal, and a short word for the chip. */
export function describeWarning(
  warning: Warning,
  status: TaskStatus,
): { readonly chip: string; readonly detail: string } {
  switch (warning.code) {
    case "stale_heartbeat":
      return {
        chip: "Quiet",
        detail: `No sign of life for ${formatDuration(warning.duration_ms ?? 0)}`,
      };
    case "slow_in_status":
      return {
        chip: "Slow",
        detail: `${formatDuration(warning.duration_ms ?? 0)} ${statusLabel(status).toLowerCase()}, usually under ${formatDuration(warning.baseline_ms ?? 0)}`,
      };
    case "review_loop":
      return {
        chip: "Loop",
        detail: `Changes requested ${warning.count ?? 0} times`,
      };
    default:
      return { chip: "Check", detail: "Needs a look" };
  }
}

export function plural(count: number, one: string, many: string = `${one}s`): string {
  return `${count} ${count === 1 ? one : many}`;
}

/** The project part of a CNF key (`project/kind/slug`). */
export function projectOf(key: string): string {
  const cut = key.indexOf("/");
  return cut < 0 ? key : key.slice(0, cut);
}
