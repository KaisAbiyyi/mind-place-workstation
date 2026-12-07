import type { DaemonClient } from "./types.ts";
/**
 * Creates a lightweight HTTP client targeting a loopback `mpw-daemon` URL.
 *
 * Only `127.0.0.1`, `localhost`, or `[::1]` URLs are accepted by default to
 * enforce the local daemon trust boundary (`ADR-001`).
 */
export declare function createHttpDaemonClient(baseUrl: string, fetchFn?: typeof fetch): DaemonClient;
