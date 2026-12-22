import type {
  DaemonClient,
  DaemonHealth,
  EvalClient,
  EvalExperimentSummary,
  EvalState,
  EvalTrialDetail,
  HomeView,
  LaneName,
  LanePage,
  OperatorClient,
  ProjectView,
  RuleBudget,
  TaskDetail,
} from "./types.ts";
import type { WorkspaceClient } from "./workspace-types.ts";

/**
 * Creates a lightweight HTTP client targeting a loopback `mpw-daemon` URL.
 *
 * Only `127.0.0.1`, `localhost`, or `[::1]` URLs are accepted by default to
 * enforce the local daemon trust boundary (`ADR-001`).
 */
export function createHttpDaemonClient(
  baseUrl: string,
  fetchFn: typeof fetch = fetch,
): DaemonClient {
  const parsed = new URL(baseUrl);
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error(
      `Refusing unsupported daemon URL protocol '${parsed.protocol}'; only http:/https: allowed`,
    );
  }
  if (parsed.username !== "" || parsed.password !== "") {
    throw new Error("Refusing daemon URL with embedded credentials");
  }
  if (
    parsed.hostname !== "127.0.0.1" &&
    parsed.hostname !== "localhost" &&
    parsed.hostname !== "::1" &&
    parsed.hostname !== "[::1]"
  ) {
    throw new Error(
      `Refusing non-loopback daemon URL host '${parsed.hostname}'; only localhost/127.0.0.1/[::1] allowed`,
    );
  }

  const normalizedBase = baseUrl.replace(/\/+$/, "");

  async function getJson<T>(path: string, token?: string, body?: unknown): Promise<T> {
    const headers: Record<string, string> = { accept: "application/json" };
    if (token !== undefined) headers.authorization = `Bearer ${token}`;
    if (body !== undefined) headers["content-type"] = "application/json";
    const response = await fetchFn(`${normalizedBase}${path}`, body === undefined
      ? { headers }
      : { method: "POST", headers, body: JSON.stringify(body) });
    if (!response.ok) {
      let detail = "";
      try {
        const body = (await response.json()) as { error?: { message?: string } };
        detail = body.error?.message ?? "";
      } catch {
        // The body was not the daemon's error JSON; the status is enough.
      }
      throw new Error(
        `Daemon request ${path} failed with status ${response.status}${detail === "" ? "" : `: ${detail}`}`,
      );
    }
    return (await response.json()) as T;
  }

  const exp = (name: string): string => `exp=${encodeURIComponent(name)}`;
  const evalClient: EvalClient = {
    experiments: async (token) =>
      (await getJson<{ experiments: readonly EvalExperimentSummary[] }>("/v1/operator/eval/experiments", token)).experiments,
    state: (token, name) => getJson<EvalState>(`/v1/operator/eval/state?${exp(name)}`, token),
    contracts: (token, name) => getJson(`/v1/operator/eval/contracts?${exp(name)}`, token),
    trial: (token, name, trial) =>
      getJson<EvalTrialDetail>(`/v1/operator/eval/trial?${exp(name)}&trial=${encodeURIComponent(trial)}`, token),
    init: (token, request) => getJson("/v1/operator/eval/init", token, request),
    build: (token, name, limit) =>
      getJson("/v1/operator/eval/build", token, { exp: name, ...(limit === undefined ? {} : { limit }) }),
    saveContract: (token, name, task, text) => getJson("/v1/operator/eval/contracts/save", token, { exp: name, task, text }),
    importContracts: (token, name, contracts) => getJson("/v1/operator/eval/contracts/import", token, { exp: name, contracts }),
    checkContracts: (token, name) => getJson("/v1/operator/eval/contracts/check", token, { exp: name }),
    freezeContracts: (token, name) => getJson("/v1/operator/eval/contracts/freeze", token, { exp: name }),
    validate: (token, name) => getJson("/v1/operator/eval/validate", token, { exp: name }),
    run: (token, request) => getJson("/v1/operator/eval/run", token, request),
    cancel: (token, name) => getJson("/v1/operator/eval/cancel", token, { exp: name }),
    report: (token, name, baseline) =>
      getJson("/v1/operator/eval/report", token, { exp: name, ...(baseline === undefined ? {} : { baseline }) }),
  };

  const part = encodeURIComponent;
  const op = "/v1/operator";
  const workspace: WorkspaceClient = {
    listed: () => getJson("/v1/workspace/projects"),
    projects: (token) => getJson(`${op}/workspace/projects`, token),
    add: (token, path) => getJson(`${op}/workspace/projects/add`, token, { path }),
    remove: (token, id) => getJson(`${op}/workspace/projects/remove`, token, { id }),
    survey: (token, id, gitignore) =>
      getJson(`${op}/workspace/projects/init/survey`, token, { id, ...(gitignore === undefined ? {} : { gitignore }) }),
    startPlan: (token, request) => getJson(`${op}/workspace/projects/init/plan`, token, request),
    plan: (token, id) => getJson(`${op}/workspace/projects/init/plan/${part(id)}`, token),
    apply: (token, request) => getJson(`${op}/workspace/projects/init/apply`, token, request),
    settings: (token) => getJson(`${op}/workspace/settings`, token),
    saveSettings: (token, mode) => getJson(`${op}/workspace/settings`, token, { default_mode: mode }),
    agents: (token) => getJson(`${op}/agents`, token),
    login: (token, request) => getJson(`${op}/agents/login`, token, request),
    logout: (token, request) => getJson(`${op}/agents/logout`, token, request),
    refreshAgent: (token, profile) => getJson(`${op}/agents/refresh`, token, { profile }),
    detectAccounts: (token) => getJson(`${op}/agents/detect`, token, {}),
    createAccount: (token, request) => getJson(`${op}/agents/create`, token, request),
    skipSetup: (token) => getJson(`${op}/agents/setup/skip`, token, {}),
    enableAccount: (token, profile) => getJson(`${op}/agents/enable`, token, { profile }),
    disableAccount: (token, profile) => getJson(`${op}/agents/disable`, token, { profile }),
    renameAccount: (token, profile, label) => getJson(`${op}/agents/rename`, token, { profile, label }),
    sessions: (token) => getJson(`${op}/sessions`, token),
    start: (token, request) => getJson(`${op}/sessions/start`, token, request),
    resume: (token, request) => getJson(`${op}/sessions/resume`, token, request),
    read: (token, id, offset, waitMs) =>
      getJson(`${op}/terminal/${part(id)}?offset=${offset}&wait_ms=${waitMs}`, token),
    send: (token, id, data) => getJson(`${op}/input`, token, { dispatch: id, data }),
    resize: (token, id, cols, rows) => getJson(`${op}/resize`, token, { dispatch: id, cols, rows }),
    close: (token, id) => getJson(`${op}/close`, token, { dispatch: id }),
    ledger: (token) => getJson(`${op}/ledger`, token),
    createRule: (token, project, request) => getJson(`${op}/projects/${part(project)}/rules/create`, token, request),
    updateRule: (token, project, request) => getJson(`${op}/projects/${part(project)}/rules/update`, token, request),
    connections: (project) => getJson(`/v1/projects/${part(project)}/connections`),
    addMcp: (token, project, request) => getJson(`${op}/projects/${part(project)}/mcp/add`, token, request),
    removeMcp: (token, project, name) => getJson(`${op}/projects/${part(project)}/mcp/remove`, token, { name }),
  };

  const operator: OperatorClient = {
    workspace,
    eval: evalClient,
    chat: {
      providers: (token) => getJson("/v1/operator/chat", token),
      start: (token, request) => getJson("/v1/operator/chat", token, request),
      result: (token, id) => getJson(`/v1/operator/chat/${encodeURIComponent(id)}`, token),
    },
    task: (token, key) => getJson(`/v1/operator/task/${key.split("/").map(encodeURIComponent).join("/")}`, token),
    pace: (token) => getJson("/v1/operator/pace", token),
    dispatch: (token, request) => getJson("/v1/operator/dispatch", token, request),
    terminal: (token, dispatch, offset) =>
      getJson(`/v1/operator/terminal/${encodeURIComponent(dispatch)}?offset=${offset}`, token),
    input: (token, dispatch, data) => getJson("/v1/operator/input", token, { dispatch, data }),
    resume: (token, dispatch) => getJson("/v1/operator/resume", token, { dispatch }),
    done: (token, task, dispatch, summary) => getJson("/v1/operator/done", token, { task, dispatch, summary }),
    complete: (token, task, dispatch, reviewer, note) =>
      getJson("/v1/operator/complete", token, { task, dispatch, reviewer, ...(note === undefined ? {} : { note }) }),
    rework: (token, task, dispatch, reviewer, note) =>
      getJson("/v1/operator/rework", token, { task, dispatch, reviewer, note }),
    templates: (token, project) => getJson(`/v1/operator/templates/${encodeURIComponent(project)}`, token),
    saveTemplate: (token, project, previous, text) => getJson("/v1/operator/templates", token, { project, previous, text }),
  };

  return {
    operator,
    health: () => getJson<DaemonHealth>("/health"),
    home: () => getJson<HomeView>("/v1/home"),
    project: (id: string) => getJson<ProjectView>(`/v1/projects/${encodeURIComponent(id)}`),
    lane: (project: string, lane: LaneName, offset: number, limit: number) =>
      getJson<LanePage>(
        `/v1/projects/${encodeURIComponent(project)}/lanes/${lane}?offset=${Math.max(0, Math.trunc(offset))}&limit=${Math.max(1, Math.trunc(limit))}`,
      ),
    task: (project: string, key: string) => {
      // A task key is `<project>/<kind>/<name>`; the path carries the last two parts.
      const parts = key.split("/");
      if (parts.length !== 3 || parts[0] !== project) {
        return Promise.reject(new Error(`Not a task of project '${project}'`));
      }
      return getJson<TaskDetail>(
        `/v1/projects/${encodeURIComponent(project)}/tasks/${encodeURIComponent(parts[1] ?? "")}/${encodeURIComponent(parts[2] ?? "")}`,
      );
    },
    ruleBudget: (project: string) =>
      getJson<RuleBudget>(`/v1/projects/${encodeURIComponent(project)}/rules/budget`),
  };
}
