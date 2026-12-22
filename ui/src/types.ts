/**
 * Shared TypeScript contracts for the Mind Place Workstation UI (`ui/`).
 *
 * UI views connect exclusively to the daemon client interface (`DaemonClient`)
 * so standalone desktop, CLI, and Mind Place host integrations share one shell.
 * The view types mirror the JSON of the daemon's read API (`/v1/...`).
 */

import type { WorkspaceClient } from "./workspace-types.ts";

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
  | "lease_expired"
  /** A session the owner started waits for an answer in its terminal (`MPW-WP25`). */
  | "session_waiting";

export interface NeedsYouItem {
  readonly kind: NeedsYouKind;
  /** The task it is about; a waiting session may have none. */
  readonly task: string | null;
  /** `session_waiting` only: the session and the registry id of its project. */
  readonly session?: string;
  readonly project?: string;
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
  /** The rule as written, and how this version came to be. Absent from an older daemon. */
  readonly body?: string | null;
  readonly reason?: string | null;
  readonly author?: string | null;
  readonly source?: string | null;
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
  /** Id of the account to run as; without it the daemon picks by its rules. */
  readonly profile?: string;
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
  /** The evaluation operator API (`/v1/operator/eval/*`, `MPW-WP22`). */
  readonly eval?: EvalClient;
  /** Projects, agents, sessions, rules and connections of the whole workstation (`MPW-WP25`). */
  readonly workspace?: WorkspaceClient;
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

/** The native side of the desktop app (`app/src-tauri`). Each answer is `null` when cancelled. */
export interface DesktopHost {
  /** Asks for a project folder with the system's own dialog. */
  pickFolder(): Promise<string | null>;
  /** Asks for a new place for MPW's own data and restarts the daemon there. */
  changeHome?(): Promise<string | null>;
}

export interface MountOptions {
  /** Current time in Unix milliseconds. Defaults to `Date.now`. */
  readonly now?: () => number;
  /** How often the open view refreshes, in milliseconds; `0` turns it off. Default 15000. */
  readonly refreshMs?: number;
  /** How often the Evaluation screen looks again at a running job, in milliseconds. Default 2000. */
  readonly evalPollMs?: number;
  /**
   * Content only: no sidebar, top bar, search, theme button or destination title (the host
   * shell owns them). Default `true`. `false` adds a small standalone header.
   */
  readonly embedded?: boolean;
  /** Default `"id"`. */
  readonly locale?: Locale;
  /**
   * The operator credential, supplied by a trusted host (the desktop app) so it is never typed.
   * It is asked for each time a screen connects, kept only in that screen's memory, and never
   * shown, stored or put in an address. Without it each operator screen asks for the token.
   */
  readonly credential?: () => Promise<string>;
  /** What only the desktop app can do. A plain browser has none of it and types paths instead. */
  readonly desktop?: DesktopHost;
  /** How often open lists of sessions and agents look again, in milliseconds. Default 2500. */
  readonly workspacePollMs?: number;
  /** Replaces single messages by key, per locale, so a host can supply its own wording. */
  readonly messages?: Readonly<Partial<Record<Locale, Readonly<Record<string, string>>>>>;
}

// ------------------------------------------------------------ evaluation (MPW-WP22 / MPW-WP23)

export type EvalProvider = "claude" | "codex" | "agy";
export type EvalSplit = "train" | "held_out";
export type EvalJobKind = "validate" | "run";
export type EvalJobStatus = "running" | "done" | "cancelled" | "failed";
export type EvalTrialStatus = "passed" | "failed" | "agent_timeout" | "setup_error";
export type EvalApiErrorKind = "usage_limit" | "rate_limit" | "server" | "auth" | "other";

export interface EvalCondition {
  readonly description: string;
  readonly strip_static_rules?: boolean;
  readonly prepare?: readonly (readonly string[])[];
  readonly reset?: readonly (readonly string[])[];
  readonly learn?: readonly (readonly string[])[];
  readonly requires?: string | null;
}

/** `experiment.json`. Fields the screen does not edit travel through unchanged. */
export interface EvalExperiment {
  readonly schema: number;
  readonly name: string;
  readonly repo: string;
  readonly branch: string;
  readonly model: string;
  readonly effort: string;
  readonly provider: EvalProvider;
  readonly replicates: number;
  readonly seed: string;
  readonly held_out_percent: number;
  readonly mpw_project: string | null;
  readonly env: Readonly<Record<string, string>>;
  readonly conditions: Readonly<Record<string, EvalCondition>>;
}

export interface EvalExperimentSummary {
  readonly id: string;
  readonly name: string | null;
  readonly model: string | null;
  readonly effort: string | null;
  readonly ready: boolean;
  readonly error: string | null;
  readonly locked: boolean;
  readonly contracts_frozen: boolean;
  readonly trials_recorded: number;
  readonly job: EvalJobStatus | null;
}

export interface EvalJob {
  readonly kind: EvalJobKind;
  readonly status: EvalJobStatus;
  readonly started_at: number;
  readonly finished_at: number | null;
  readonly log: readonly string[];
  readonly result: Readonly<Record<string, unknown>> | null;
  readonly error: string | null;
  readonly error_code: string | null;
}

export interface EvalTask {
  readonly id: string;
  readonly pr: number;
  readonly title: string;
  readonly order: number;
  readonly split: EvalSplit;
  readonly validation?: { readonly fails_before: boolean; readonly passes_after: boolean } | null;
}

export interface EvalApiError {
  readonly kind: EvalApiErrorKind;
  readonly status: number | null;
  readonly detail: string;
  readonly resets: string | null;
}

export interface EvalPlanTrial {
  readonly trial: string;
  readonly task: string;
  readonly condition: string;
  readonly replicate: number;
  readonly split: EvalSplit;
  readonly status: EvalTrialStatus | null;
  readonly passed: boolean | null;
  readonly api_error: EvalApiError | null;
  readonly note: string | null;
  readonly finished_at: number | null;
  readonly has_raw: boolean;
  readonly done: boolean;
  readonly blocked: string | null;
}

export interface EvalPlan {
  readonly trials_done: number;
  readonly planned_per_condition: Readonly<Record<string, number>>;
  readonly blocked: Readonly<Record<string, string>>;
  readonly trials: readonly EvalPlanTrial[];
}

export interface EvalContractLock {
  readonly frozen_at: number;
  readonly files: Readonly<Record<string, string>>;
}

export interface EvalInterval {
  readonly mean: number;
  readonly low: number;
  readonly high: number;
  readonly resamples: number;
}

export interface EvalPaired {
  readonly n: number;
  readonly median_baseline: number | null;
  readonly median_other: number | null;
  readonly wilcoxon: { readonly n: number; readonly p_value: number; readonly method: string };
  readonly difference: EvalInterval | null;
}

export interface EvalComparison {
  readonly baseline: string;
  readonly condition: string;
  readonly scope: "all" | "train" | "held_out";
  readonly tasks: number;
  readonly mcnemar: { readonly only_first: number; readonly only_second: number; readonly p_value: number; readonly method: string };
  readonly pass_rate_difference: EvalInterval | null;
  readonly tokens: EvalPaired;
  readonly duration_s: EvalPaired;
  readonly partial_score: EvalPaired;
}

export interface EvalMetrics {
  readonly condition: string;
  readonly scope: "all" | "train" | "held_out";
  readonly trials: number;
  readonly pass_rate: number | null;
  readonly median_tokens: number | null;
  readonly median_duration_s: number | null;
  readonly median_cost_usd: number | null;
  readonly mean_partial_score: number | null;
  readonly scored: number;
}

export interface EvalCoverage {
  readonly condition: string;
  readonly description: string;
  readonly blocked: string | null;
  readonly planned: number;
  readonly trials: number;
  readonly passed: number;
  readonly failed: number;
  readonly timed_out: number;
  readonly setup_errors: number;
  readonly setup_error_tokens: number;
}

export interface EvalCurveRow {
  readonly order: number;
  readonly task: string;
  readonly split: EvalSplit;
  readonly points: Readonly<Record<string, { readonly position: number; readonly rate: number; readonly cumulative: number }>>;
}

/** `summary.json`. */
export interface EvalReport {
  readonly experiment: string;
  readonly model: string;
  readonly effort: string;
  readonly baseline: string;
  readonly replicates: number;
  readonly train_tasks: number;
  readonly held_out_tasks: number;
  readonly coverage: readonly EvalCoverage[];
  readonly metrics: readonly EvalMetrics[];
  readonly comparisons: readonly EvalComparison[];
  readonly curve: readonly EvalCurveRow[];
}

export interface EvalState {
  readonly experiment: EvalExperiment;
  readonly ready: boolean;
  readonly not_ready: string | null;
  readonly work_dir: string | null;
  readonly work_dir_error: string | null;
  readonly taskset: { readonly tasks: readonly EvalTask[] } | null;
  readonly contracts: {
    readonly drafts: readonly string[];
    readonly frozen: EvalContractLock | null;
    readonly frozen_flag: boolean;
    readonly verified: boolean;
    readonly error: string | null;
  };
  readonly meta: { readonly model: string; readonly effort: string; readonly started_at: number } | null;
  readonly plan: EvalPlan | null;
  readonly report: {
    readonly summary: EvalReport | null;
    readonly markdown: string | null;
    readonly markdown_truncated: boolean;
  };
  readonly job: EvalJob | null;
  readonly active_job: { readonly kind: EvalJobKind; readonly experiment: string } | null;
}

export interface EvalTrialDetail {
  readonly trial: string;
  readonly lessons: {
    readonly total_tokens?: number | null;
    readonly model?: string;
    readonly candidates?: readonly unknown[];
    readonly promoted?: readonly string[];
  } | null;
  readonly change_patch: { readonly preview: string | null; readonly truncated: boolean };
  readonly files: readonly string[];
}

export interface EvalRunRequest {
  readonly exp: string;
  readonly confirm_name: string;
  readonly max_trials?: number;
  readonly conditions?: readonly string[];
  readonly replicates?: readonly number[];
}

/** One method per `/v1/operator/eval/*` route. Only `run` spends model quota. */
export interface EvalClient {
  experiments(token: string): Promise<readonly EvalExperimentSummary[]>;
  state(token: string, exp: string): Promise<EvalState>;
  contracts(token: string, exp: string): Promise<{ readonly contracts: Readonly<Record<string, string>>; readonly frozen: EvalContractLock | null }>;
  trial(token: string, exp: string, trial: string): Promise<EvalTrialDetail>;
  init(token: string, request: {
    readonly exp: string;
    readonly repo?: string;
    readonly experiment?: EvalExperiment;
    readonly work_dir?: string;
  }): Promise<{ readonly experiment: EvalExperiment; readonly work_dir: string | null; readonly ready: boolean; readonly not_ready: string | null }>;
  build(token: string, exp: string, limit?: number): Promise<{ readonly tasks: number; readonly train: number; readonly held_out: number; readonly excluded: readonly unknown[] }>;
  saveContract(token: string, exp: string, task: string, text: string): Promise<unknown>;
  importContracts(token: string, exp: string, contracts: Readonly<Record<string, string>>): Promise<{ readonly imported: number }>;
  checkContracts(token: string, exp: string): Promise<{ readonly gaps: readonly { readonly task: string; readonly missing: readonly string[] }[]; readonly without_contract: readonly string[] }>;
  freezeContracts(token: string, exp: string): Promise<{ readonly hash: string; readonly files: Readonly<Record<string, string>> }>;
  validate(token: string, exp: string): Promise<unknown>;
  run(token: string, request: EvalRunRequest): Promise<unknown>;
  cancel(token: string, exp: string): Promise<unknown>;
  report(token: string, exp: string, baseline?: string): Promise<{ readonly trials: number; readonly markdown: string; readonly summary: EvalReport | null }>;
}
