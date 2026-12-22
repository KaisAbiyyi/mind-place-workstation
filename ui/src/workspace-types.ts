/** The JSON of the daemon's workspace API (`/v1/operator/…`, `MPW-WP25`). */

export type AgentProvider = "claude" | "agy";
export type PermissionMode = "ask" | "plan" | "auto_edit" | "auto" | "full";
export type SessionPlace = "worktree" | "project";
export type ProjectState = "registered" | "initializing" | "ready" | "error";

/** A project as anyone on this computer may see it: never its path. */
export interface ListedProject {
  readonly id: string;
  readonly name: string;
  readonly state: ProjectState;
  readonly topics: readonly string[];
}

export interface WorkspaceProject {
  readonly id: string;
  readonly name: string;
  readonly state: ProjectState;
  /** Project ids in the log of the folder; the board of one opens with any of them. */
  readonly topics: readonly string[];
  readonly path: string;
  readonly added_at_ms: number;
  readonly error: string | null;
  /** The account used here last (`MPW-WP26`). */
  readonly last_profile?: string | null;
}

/** An account as sessions and the ledger name it. */
export interface AccountRef {
  readonly id: string;
  readonly label: string;
}

export interface AgentStatus {
  readonly id: string;
  readonly provider: AgentProvider;
  readonly kind: "isolated" | "system";
  readonly label: string;
  /** `false` once it was detached from Mind Place. */
  readonly enabled: boolean;
  /** Nobody was ever seen signed in to it; it is attached the first time it is ready. */
  readonly pending: boolean;
  /** The terminal login folder this separate login was offered for. */
  readonly found_as: string | null;
  readonly path: string | null;
  readonly version: string | null;
  readonly state: "checking" | "missing" | "signed_out" | "ready" | "unknown";
  readonly auth_method: string | null;
  readonly expires_at: string | number | null;
  readonly isolation: "isolated" | "system" | "unknown";
  readonly reason: "not_installed" | "no_answer" | "not_isolated" | "version_has_no_status" | null;
  readonly modes: readonly PermissionMode[];
  readonly checked_at_ms: number | null;
}

export interface WorkspaceSession {
  readonly id: string;
  readonly kind: "session" | "plan" | "task";
  readonly project: string;
  readonly project_name: string;
  readonly provider: string;
  readonly profile?: AccountRef | null;
  readonly mode: PermissionMode | null;
  readonly model: string | null;
  readonly place: SessionPlace;
  readonly task: string | null;
  readonly status: string;
  readonly started_at_ms: number;
  readonly finished_at_ms: number | null;
  readonly exit_code: number | null;
  readonly resumable: boolean;
  readonly alive: boolean;
  readonly note: string | null;
  /** `false` for a task session without a terminal. */
  readonly terminal?: boolean;
}

export interface TerminalChunk {
  readonly data_base64: string;
  readonly next_offset: number;
  readonly truncated: boolean;
  readonly alive: boolean;
  readonly cols: number;
  readonly rows: number;
  readonly exit_code: number | null;
}

export interface RuleSource {
  readonly path: string;
  readonly sha256: string;
  readonly start_line: number;
  readonly end_line: number;
}

export interface RuleDraft {
  readonly title: string;
  readonly body: string;
  readonly source: RuleSource;
}

export interface InitSurvey {
  readonly id: string;
  readonly git: "none" | "clean" | "dirty" | "unsupported";
  readonly changes: number;
  readonly new_repository: boolean;
  readonly inside_repository: boolean;
  readonly store: boolean;
  readonly store_problem: string | null;
  readonly identity: { readonly ready: boolean; readonly name: string | null };
  readonly files: number;
  readonly bytes: number;
  readonly truncated: boolean;
  readonly large: readonly { readonly path: string; readonly bytes: number }[];
  readonly rule_files: readonly { readonly path: string; readonly bytes: number; readonly sha256: string }[];
  readonly gitignore: string | null;
  readonly gitignore_before: string | null;
  readonly commit_files: readonly string[];
  readonly commit_total: number;
  readonly commit_message: string;
}

export interface InitPlan {
  readonly valid: boolean;
  readonly gitignore: string | null;
  /** Paths left out of the first commit; a folder ends in `/`. */
  readonly exclude: readonly string[];
  /** Entries the agent proposed that match nothing in the folder. */
  readonly exclude_unmatched: readonly string[];
  readonly rules: readonly (RuleDraft & { readonly problem: string | null })[];
  readonly problems: readonly { readonly title: string; readonly message: string }[];
}

export interface InitApply {
  readonly id: string;
  readonly gitignore?: string;
  readonly exclude: readonly string[];
  readonly rules: readonly RuleDraft[];
  readonly identity?: { readonly name: string; readonly email: string };
}

export interface StartSession {
  readonly project: string;
  readonly provider: AgentProvider;
  readonly profile?: string;
  readonly mode: PermissionMode;
  readonly place: SessionPlace;
  readonly model?: string;
  readonly prompt?: string;
  readonly task?: string;
  readonly checks?: readonly { readonly path: string }[];
  readonly confirm_full_access?: boolean;
}

export interface LedgerEntry {
  readonly id: string;
  readonly project: string;
  readonly project_name: string;
  readonly task: string;
  readonly free: boolean;
  readonly provider: string;
  readonly profile?: AccountRef | null;
  readonly source: string;
  readonly mode: PermissionMode | null;
  readonly place: string | null;
  readonly started_at_ms: number;
  readonly duration_ms: number | null;
  readonly tokens: { readonly input_tokens: number; readonly cached_tokens: number; readonly output_tokens: number } | null;
  readonly cost_usd: number | null;
  readonly running: boolean;
}

export interface LedgerView {
  readonly entries: readonly LedgerEntry[];
  readonly pace: readonly {
    readonly project: string;
    readonly project_name: string;
    readonly source: string;
    readonly level: "yellow" | "red";
    readonly pace: { readonly daily_burn: number; readonly safe_daily_pace: number | null };
  }[];
}

export interface RuleAnswer {
  readonly key: string;
  readonly saved: boolean;
  readonly issues: readonly { readonly severity: string; readonly message: string }[];
}

export interface HiddenValue {
  readonly name: string;
  readonly value: string;
}

export interface ConnectionsView {
  readonly skills: readonly {
    readonly name: string;
    readonly description: string | null;
    readonly registry: string | null;
    readonly commit: string | null;
    readonly trusted: boolean;
    readonly trust_label: string | null;
    readonly tags: readonly string[];
  }[];
  readonly mcp: readonly {
    readonly name: string;
    readonly command: string | null;
    readonly args: readonly string[];
    readonly url: string | null;
    readonly env: readonly HiddenValue[];
    readonly headers: readonly HiddenValue[];
    readonly scope: "project" | "profile";
    readonly source: string;
    readonly editable: boolean;
  }[];
  readonly problems: readonly { readonly source: string; readonly message: string }[];
}

export interface WorkspaceSettings {
  readonly default_mode: PermissionMode;
  readonly setup_skipped?: boolean;
  readonly claude_missing?: boolean;
  readonly home: string;
  readonly version: string;
  readonly daemon: string;
}

export interface AgentRequest {
  readonly profile: string;
  readonly confirm_system?: boolean;
}

/** A terminal login that was found and has no separate login in Mind Place yet. */
export interface Candidate {
  readonly folder: string;
  readonly suggested_label: string;
}

/** One method per route. Every method but `connections` carries the operator token. */
export interface WorkspaceClient {
  listed(): Promise<readonly ListedProject[]>;
  projects(token: string): Promise<readonly WorkspaceProject[]>;
  add(token: string, path: string): Promise<unknown>;
  remove(token: string, id: string): Promise<unknown>;
  survey(token: string, id: string, gitignore?: string): Promise<InitSurvey>;
  startPlan(token: string, request: { readonly id: string; readonly provider: AgentProvider; readonly profile?: string }): Promise<{ readonly id: string }>;
  plan(token: string, id: string): Promise<InitPlan | null>;
  apply(token: string, request: InitApply): Promise<unknown>;
  settings(token: string): Promise<WorkspaceSettings>;
  saveSettings(token: string, mode: PermissionMode): Promise<WorkspaceSettings>;
  agents(token: string): Promise<readonly AgentStatus[]>;
  login(token: string, request: AgentRequest): Promise<{ readonly id: string }>;
  logout(token: string, request: AgentRequest): Promise<{ readonly id: string }>;
  refreshAgent(token: string, profile: string): Promise<unknown>;
  /** Looks for terminal logins; changes nothing. */
  detectAccounts(token: string): Promise<readonly Candidate[]>;
  createAccount(token: string, request: { readonly provider: AgentProvider; readonly label?: string; readonly found_as?: string }): Promise<AgentStatus>;
  /** "Later", for the accounts that were found. */
  skipSetup(token: string): Promise<unknown>;
  enableAccount(token: string, profile: string): Promise<unknown>;
  disableAccount(token: string, profile: string): Promise<unknown>;
  renameAccount(token: string, profile: string, label: string): Promise<unknown>;
  sessions(token: string): Promise<readonly WorkspaceSession[]>;
  start(token: string, request: StartSession): Promise<{ readonly id: string }>;
  resume(token: string, request: { readonly id: string; readonly confirm_full_access?: boolean }): Promise<{ readonly id: string }>;
  read(token: string, id: string, offset: number, waitMs: number): Promise<TerminalChunk>;
  send(token: string, id: string, data: string): Promise<unknown>;
  resize(token: string, id: string, cols: number, rows: number): Promise<unknown>;
  close(token: string, id: string): Promise<unknown>;
  ledger(token: string): Promise<LedgerView>;
  createRule(token: string, project: string, request: {
    readonly title: string; readonly body: string; readonly reason: string; readonly task?: string; readonly dry_run?: boolean;
  }): Promise<RuleAnswer>;
  updateRule(token: string, project: string, request: {
    readonly key: string; readonly title?: string; readonly body: string; readonly reason: string; readonly dry_run?: boolean;
  }): Promise<RuleAnswer>;
  connections(project: string): Promise<ConnectionsView>;
  addMcp(token: string, project: string, request: {
    readonly name: string; readonly command?: string; readonly args?: readonly string[]; readonly url?: string;
  }): Promise<ConnectionsView>;
  removeMcp(token: string, project: string, name: string): Promise<ConnectionsView>;
}
