/**
 * Shared TypeScript contracts for the Mind Place Workstation UI (`ui/`).
 *
 * UI views connect exclusively to the daemon client interface (`DaemonClient`)
 * so standalone desktop, CLI, and Mind Place host integrations share one shell.
 * The view types mirror the JSON of the daemon's read API (`/v1/...`).
 */

export interface DaemonHealth {
  readonly status: string;
  readonly mode: string;
  readonly version: string;
  readonly cnf_spec_version: string;
  readonly cnf_dialect_version: string;
}

export type TaskStatus =
  | "backlog"
  | "blocked"
  | "ready"
  | "local_gate"
  | "owner_gate"
  | "claimed"
  | "in_progress"
  | "review"
  | "done";

export type LaneName = "now" | "up_next" | "last_done";

/** One "running long" signal. Which numbers are present depends on `code`. */
export interface Warning {
  readonly code: "stale_heartbeat" | "slow_in_status" | "review_loop";
  readonly duration_ms?: number;
  readonly baseline_ms?: number;
  readonly count?: number;
}

export interface TaskItem {
  readonly key: string;
  readonly project: string;
  readonly title: string;
  readonly status: TaskStatus;
  readonly importance: number;
  readonly depends_on: readonly string[];
  readonly completed_at_ms: number | null;
  readonly open_questions: number;
  readonly owner: string | null;
  readonly since_ms: number | null;
  readonly last_note: string | null;
  readonly warnings: readonly Warning[];
}

export interface LanePage {
  readonly total: number;
  readonly offset: number;
  readonly has_more: boolean;
  readonly tasks: readonly TaskItem[];
}

export type NeedsYouKind =
  | "question"
  | "review"
  | "blocked"
  | "changes_requested"
  | "ci_red"
  | "lease_expired";

export interface NeedsYouItem {
  readonly kind: NeedsYouKind;
  readonly task: string;
  readonly title: string;
  readonly text: string;
  readonly by: string | null;
  readonly since_ms: number;
}

export interface ProjectSummary {
  readonly id: string;
  readonly name: string;
  readonly tasks: number;
  readonly rules: number;
  readonly now: number;
  readonly up_next: number;
  readonly last_done: number;
  readonly active: number;
  readonly oldest_active_since_ms: number | null;
  readonly done_last_7_days: number;
}

/** Whether phone notifications are on. Never a topic, token, chat or server address. */
export interface NotificationStatus {
  readonly active: boolean;
  readonly ntfy: boolean;
  readonly telegram: boolean;
  /** A target is half set. */
  readonly misconfigured: boolean;
}

export interface HomeView {
  readonly generated_at_ms: number;
  /** Absent from an older daemon. */
  readonly notifications?: NotificationStatus;
  readonly projects: readonly ProjectSummary[];
  readonly needs_you: readonly NeedsYouItem[];
  readonly in_progress: readonly { readonly project: string; readonly tasks: readonly TaskItem[] }[];
  readonly running_long: readonly TaskItem[];
  readonly thresholds: { readonly stale_heartbeat_ms: number; readonly max_review_loops: number };
}

export interface ChainEntry {
  readonly key: string;
  readonly clause: string | null;
  readonly scope: "project" | "task";
  readonly task: string | null;
  readonly title: string;
  readonly rev: number;
  readonly change: "amend" | "editorial" | "retract" | null;
  readonly retired: boolean;
  readonly effective: boolean;
  readonly forked: boolean;
  /** Older versions this rule replaces. */
  readonly supersedes: readonly string[];
  readonly superseded_by: readonly string[];
  readonly created_seq: number;
  readonly created_at_ms: number;
}

export interface ProjectView {
  readonly id: string;
  readonly name: string;
  readonly generated_at_ms: number;
  readonly lanes: Readonly<Record<LaneName, LanePage>>;
  readonly ignored: readonly string[];
  readonly ruleset: {
    readonly hash: string;
    readonly count: number;
    readonly forks: readonly string[];
  };
  /** Newest created first. */
  readonly chain: readonly ChainEntry[];
}

/** A task as the detail view shows it (`GET /v1/projects/<id>/tasks/<kind>/<name>`). */
export interface TaskDetail {
  readonly key: string;
  readonly project: string;
  readonly title: string;
  readonly summary: string;
  readonly body: string | null;
  readonly status: TaskStatus | null;
  readonly importance: number | null;
  readonly since_ms: number | null;
  readonly owner: string | null;
  readonly last_note: string | null;
  readonly warnings: readonly Warning[];
  readonly environment: string | null;
  readonly lock: string | null;
  readonly open_questions: number;
  readonly acceptance: readonly { readonly text: string; readonly done: boolean }[];
  readonly prerequisites: readonly TaskRef[];
  readonly opens: readonly TaskRef[];
  readonly rules: readonly {
    readonly key: string;
    readonly clause: string | null;
    readonly title: string;
    readonly scope: "project" | "task";
  }[];
  readonly ruleset_hash: string;
}

export interface TaskRef {
  readonly key: string;
  readonly title: string;
  /** `null` when the task no longer exists. */
  readonly status: TaskStatus | null;
}

export type RoleName = "implementor" | "reviewer" | "planner";

/** What one role reads at the start, against its budget (`GET .../rules/budget`). */
export interface RoleBudget {
  readonly role: RoleName;
  readonly budget_tokens: number;
  readonly tokens?: number;
  readonly always_tokens?: number;
  readonly included?: number;
  readonly omitted?: number;
  /** Set instead of the counts when the rules could not be compiled. */
  readonly error?: string;
}

export interface RuleBudget {
  readonly ruleset_hash: string;
  readonly roles: readonly RoleBudget[];
}

export interface DaemonClient {
  readonly operator?: OperatorClient;
  health(): Promise<DaemonHealth>;
  home(): Promise<HomeView>;
  project(id: string): Promise<ProjectView>;
  lane(project: string, lane: LaneName, offset: number, limit: number): Promise<LanePage>;
  task(project: string, key: string): Promise<TaskDetail>;
  ruleBudget(project: string): Promise<RuleBudget>;
}

export interface PaceWarning {
  readonly source: string;
  readonly level: "green" | "yellow" | "red" | "reset_due";
  readonly daily_burn: number;
  readonly safe_daily_pace: number | null;
}

export type TaskRunner = "copy-prompt" | "claude" | "codex" | "agy";
export type TaskMode = "headless" | "pty";

export interface TaskDispatch {
  readonly task: string;
  readonly owner: string;
  readonly runner: TaskRunner;
  readonly mode: TaskMode;
  readonly checks: readonly { readonly path: string; readonly text?: string }[];
  readonly source?: string;
  readonly model?: string;
  readonly effort?: string;
  readonly template_version?: string;
}

export interface OperatorSession {
  readonly dispatch: string;
  readonly runner: TaskRunner;
  readonly mode: TaskMode;
  readonly worktree: string;
  readonly source: string | null;
  readonly model: string | null;
  readonly effort: string | null;
  readonly pty_alive: boolean;
  readonly resumable: boolean;
  readonly note: string | null;
}

export interface OperatorTask {
  readonly status?: TaskStatus | null;
  readonly copy_prompt?: string | null;
  readonly session: OperatorSession | null;
  readonly checkpoint: string | null;
  readonly pinned_ruleset: string | null;
  readonly review_prompt?: string | null;
  /** Set while the task is in Review: the work being judged and who did it. */
  readonly review?: { readonly dispatch: string; readonly implementor: string | null } | null;
  readonly reworks: number;
  readonly ledger: {
    readonly source: string;
    readonly estimated_cost_usd: number | null;
    readonly usage: {
      readonly model: string | null;
      readonly tokens: { readonly input_tokens: number; readonly cached_tokens: number; readonly output_tokens: number } | null;
    };
  } | null;
  readonly pr: { readonly number: number; readonly title: string; readonly state: string; readonly head: string; readonly checks: string } | null;
}

export interface OperatorClient {
  readonly chat?: ProjectChatClient;
  task(token: string, key: string): Promise<OperatorTask>;
  pace(token: string): Promise<readonly PaceWarning[]>;
  dispatch(token: string, request: TaskDispatch): Promise<{ readonly dispatch: string; readonly prompt: string | null; readonly pace_warnings: readonly PaceWarning[] }>;
  terminal(token: string, dispatch: string, offset: number): Promise<{
    readonly data_base64: string; readonly next_offset: number; readonly truncated: boolean; readonly alive: boolean;
  }>;
  input(token: string, dispatch: string, data: string): Promise<unknown>;
  resume(token: string, dispatch: string): Promise<unknown>;
  done(token: string, task: string, dispatch: string, summary: string): Promise<unknown>;
  /** Review → Done, accepted by `reviewer` (who must not be the one who did the work). */
  complete(token: string, task: string, dispatch: string, reviewer: string, note?: string): Promise<unknown>;
  /** Review → In Progress: `reviewer` asks for changes. */
  rework(token: string, task: string, dispatch: string, reviewer: string, note: string): Promise<unknown>;
  templates(token: string, project: string): Promise<readonly PromptVersion[]>;
  saveTemplate(token: string, project: string, previous: string | null, text: string): Promise<readonly PromptVersion[]>;
}

export type ChatProvider = "anthropic" | "open_ai";

export interface ProjectChatClient {
  providers(token: string): Promise<readonly ChatProvider[]>;
  start(token: string, request: {
    readonly project: string;
    readonly provider: ChatProvider;
    readonly model: string;
    readonly effort?: string;
    readonly prompt: string;
  }): Promise<{ readonly id: string }>;
  result(token: string, id: string): Promise<
    { readonly status: "running" } | { readonly status: "done"; readonly text: string } | { readonly status: "failed"; readonly message: string }
  >;
}

export interface PromptVersion {
  readonly version: string;
  readonly previous: string | null;
  readonly head: boolean;
  readonly text: string;
}
export type Locale = "id" | "en";

export interface MountHandle {
  /** Removes the listeners, the refresh timer and everything mounted. Safe to call twice. */
  destroy(): void;
  /** The same as `destroy()`. */
  unmount(): void;
  /** Switches the language without losing the open view. */
  setLocale(locale: Locale): void;
}

export interface MountOptions {
  /** Current time in Unix milliseconds. Defaults to `Date.now`. */
  readonly now?: () => number;
  /** How often the open view refreshes, in milliseconds; `0` turns it off. Default 15000. */
  readonly refreshMs?: number;
  /**
   * Content only: no sidebar, top bar, search, theme button or destination title (the host
   * shell owns them). Default `true`. `false` adds a small standalone header.
   */
  readonly embedded?: boolean;
  /** Default `"id"`. */
  readonly locale?: Locale;
  /** Replaces single messages by key, per locale, so a host can supply its own wording. */
  readonly messages?: Readonly<Partial<Record<Locale, Readonly<Record<string, string>>>>>;
}
