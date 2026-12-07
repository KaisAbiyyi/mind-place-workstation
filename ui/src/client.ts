import type {
  DaemonClient,
  DaemonHealth,
  HomeView,
  LaneName,
  LanePage,
  ProjectView,
  RuleBudget,
  TaskDetail,
} from "./types.ts";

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

  async function getJson<T>(path: string): Promise<T> {
    const response = await fetchFn(`${normalizedBase}${path}`, {
      headers: { accept: "application/json" },
    });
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

  return {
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
