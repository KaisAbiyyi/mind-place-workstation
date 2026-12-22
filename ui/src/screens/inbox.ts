import type { DomNode } from "../dom.ts";
import { projectOf } from "../format.ts";
import { emptyState, listCard } from "../kit/primitives.ts";
import type { HomeView, NeedsYouItem } from "../types.ts";
import { heading, type Env } from "./common.ts";
import { needsRow, notifyStatus } from "./home.ts";
import { field, selectInput } from "./panel.ts";

/** A project as the filter knows it: its name, and every id its items may carry. */
export interface FilterProject {
  readonly id: string;
  readonly name: string;
  readonly ids: readonly string[];
}

function belongs(item: NeedsYouItem, project: FilterProject): boolean {
  const id = item.project ?? (item.task === null ? "" : projectOf(item.task));
  return id === project.id || project.ids.includes(id);
}

/** Everything that waits for the owner, of every project or of one. */
export function renderInbox(
  env: Env,
  home: HomeView,
  projects: readonly FilterProject[],
  chosen: string,
  choose: (id: string) => void,
): DomNode[] {
  const { t } = env.i18n;
  const project = projects.find((item) => item.id === chosen);
  const items = project === undefined ? home.needs_you : home.needs_you.filter((item) => belongs(item, project));
  const filter = selectInput(env, "inbox-project", choose);
  filter.choices([{ value: "", label: t("filter.allProjects") }, ...projects.map((item) => ({ value: item.id, label: item.name }))], project?.id ?? "");
  return [
    heading(env, "h2", "mpw-inbox-title", t("nav.inbox"), "ui2-h2"),
    items.length === 0 ? null : env.dom.h("p", { class: "ui2-lead" }, t("inbox.lead", { count: items.length })),
    notifyStatus(env, home),
    env.dom.h("div", { class: "mpw-filters" }, field(env, t("session.project"), filter)),
    items.length === 0
      ? emptyState(env.dom, { title: t("home.needs.empty.title"), body: t("home.needs.empty.body") })
      : listCard(env.dom, items.map((item) => needsRow(env, item)), { "data-list": "inbox" }),
  ].filter((node): node is DomNode => node !== null);
}
