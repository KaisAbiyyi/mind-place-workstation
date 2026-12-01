import type { DaemonClient, DaemonHealth } from "./types.ts";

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

  return {
    async health(): Promise<DaemonHealth> {
      const response = await fetchFn(`${normalizedBase}/health`, {
        headers: { accept: "application/json" },
      });
      if (!response.ok) {
        throw new Error(`Daemon health check failed with status ${response.status}`);
      }
      return (await response.json()) as DaemonHealth;
    },
  };
}
