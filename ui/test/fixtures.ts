import type {
  ChainEntry,
  DaemonClient,
  HomeView,
  LaneName,
  LanePage,
  ProjectView,
  TaskItem,
} from "../src/index.ts";

export const NOW = 1_800_000_000_000;
export const HOUR = 3_600_000;

export function task(partial: Partial<TaskItem> & { key: string }): TaskItem {
  return {
    project: "demo",
    title: `Task ${partial.key}`,
    status: "ready",
    importance: 0,
    depends_on: [],
    completed_at_ms: null,
    open_questions: 0,
    owner: null,
    since_ms: null,
    last_note: null,
    warnings: [],
    ...partial,
  };
}

export function home(): HomeView {
  const running = task({
    key: "demo/task/running",
    title: "Parse the log",
    status: "in_progress",
    owner: "agent-one",
    since_ms: NOW - 10 * HOUR,
    last_note: "wrote the parser",
    open_questions: 1,
    warnings: [
      { code: "stale_heartbeat", duration_ms: 10 * HOUR },
      { code: "slow_in_status", duration_ms: 10 * HOUR, baseline_ms: 8 * HOUR },
    ],
  });
  const review = task({
    key: "demo/task/review",
    title: "Review me",
    status: "review",
    owner: "agent-two",
    since_ms: NOW - 3 * HOUR,
    warnings: [{ code: "review_loop", count: 3 }],
  });
  return {
    generated_at_ms: NOW,
    projects: [
      {
        id: "demo",
        name: "Demo project",
        tasks: 12,
        rules: 2,
        now: 11,
        up_next: 0,
        last_done: 1,
        active: 2,
        oldest_active_since_ms: NOW - 10 * HOUR,
        done_last_7_days: 3,
      },
      {
        id: "empty",
        name: "Empty project",
        tasks: 0,
        rules: 0,
        now: 0,
        up_next: 0,
        last_done: 0,
        active: 0,
        oldest_active_since_ms: null,
        done_last_7_days: 0,
      },
    ],
    needs_you: [
      {
        kind: "question",
        task: "demo/task/running",
        title: "Parse the log",
        text: "Which folder?",
        by: "agent-one",
        since_ms: NOW - 9 * HOUR,
      },
      {
        kind: "review",
        task: "demo/task/review",
        title: "Review me",
        text: "finally done",
        by: "agent-two",
        since_ms: NOW - 3 * HOUR,
      },
    ],
    in_progress: [{ project: "demo", tasks: [review, running] }],
    running_long: [running, review],
    thresholds: { stale_heartbeat_ms: 2 * HOUR, max_review_loops: 2 },
  };
}

export function lanePage(prefix: string, total: number, offset: number, count: number): LanePage {
  const end = Math.min(total, offset + count);
  return {
    total,
    offset,
    has_more: end < total,
    tasks: Array.from({ length: end - offset }, (_, index) =>
      task({ key: `demo/task/${prefix}${offset + index + 1}`, title: `${prefix} ${offset + index + 1}` }),
    ),
  };
}

export function chain(): ChainEntry[] {
  const entry = (partial: Partial<ChainEntry> & { key: string; created_seq: number }): ChainEntry => ({
    clause: null,
    scope: "project",
    task: null,
    title: partial.key,
    rev: 1,
    change: null,
    retired: false,
    effective: true,
    forked: false,
    supersedes: [],
    superseded_by: [],
    created_at_ms: NOW,
    ...partial,
  });
  return [
    entry({
      key: "demo/rule/a2",
      clause: "R-001",
      title: "Check your work, and say how",
      change: "amend",
      supersedes: ["demo/rule/a1"],
      created_seq: 3,
    }),
    entry({ key: "demo/rule/b1", clause: "R-002", title: "Keep it small", created_seq: 2 }),
    entry({
      key: "demo/rule/a1",
      clause: "R-001",
      title: "Check your work",
      effective: false,
      superseded_by: ["demo/rule/a2"],
      created_seq: 1,
    }),
  ];
}

export function projectView(): ProjectView {
  return {
    id: "demo",
    name: "Demo project",
    generated_at_ms: NOW,
    lanes: {
      now: lanePage("now", 11, 0, 5),
      up_next: lanePage("next", 0, 0, 5),
      last_done: lanePage("done", 1, 0, 5),
    },
    ignored: [],
    ruleset: { hash: `sha256:${"ab".repeat(32)}`, count: 2, forks: [] },
    chain: chain(),
  };
}

export interface Calls {
  home: number;
  project: string[];
  lane: [string, LaneName, number, number][];
}

/** A client over fixed data that records what the UI asked for. */
export function fakeClient(overrides: Partial<DaemonClient> = {}): { client: DaemonClient; calls: Calls } {
  const calls: Calls = { home: 0, project: [], lane: [] };
  const client: DaemonClient = {
    health: async () => ({
      status: "read-only",
      mode: "daemon-first",
      version: "0.1.0",
      cnf_spec_version: "cnf-v1",
      cnf_dialect_version: "mpw-cnf-v1-draft",
    }),
    home: async () => {
      calls.home += 1;
      return home();
    },
    project: async (id) => {
      calls.project.push(id);
      if (id !== "demo") {
        throw new Error(`no project '${id}'`);
      }
      return projectView();
    },
    lane: async (project, lane, offset, limit) => {
      calls.lane.push([project, lane, offset, limit]);
      return lanePage(lane === "now" ? "now" : lane, lane === "now" ? 11 : 1, offset, limit);
    },
    ...overrides,
  };
  return { client, calls };
}
