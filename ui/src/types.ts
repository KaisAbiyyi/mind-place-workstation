/**
 * Shared TypeScript contracts for the Mind Place Workstation UI (`ui/`).
 *
 * UI views connect exclusively to the daemon client interface (`DaemonClient`)
 * so standalone desktop, CLI, and Mind Place host integrations share one shell.
 */

export interface DaemonHealth {
  readonly status: string;
  readonly mode: string;
  readonly version: string;
  readonly cnf_spec_version: string;
  readonly cnf_dialect_version: string;
}

export interface DaemonClient {
  health(): Promise<DaemonHealth>;
}

export interface MountHandle {
  unmount(): void;
}
