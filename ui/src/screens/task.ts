import type { DomNode } from "../dom.ts";
import { codeOf, formatDuration, statusLabel } from "../format.ts";
import { button, card, emptyState, tag, technicalDetails } from "../kit/primitives.ts";
import type { TaskDetail, TaskRef, TaskStatus } from "../types.ts";
import { fid, statusTag, type Env, warningTags } from "./common.ts";

const FLOW: readonly TaskStatus[] = ["ready", "claimed", "in_progress", "review", "done"];

/** The steps a task goes through; a status outside the flow (Blocked, a gate) is shown first. */
export function stepsOf(status: TaskStatus | null): readonly TaskStatus[] {
  return status === null || FLOW.includes(status) ? FLOW : [status, ...FLOW];
}

/** The text of a task body without its checklist lines, as paragraphs. */
export function paragraphs(body: string | null): string[] {
  if (body === null) {
    return [];
  }
  return body
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "" && !/^[-*]\s+\[[ xX]\]/.test(line));
}

function refRow(env: Env, ref: TaskRef): DomNode {
  const { h } = env.dom;
  const label = `${codeOf(ref.key)}`;
  const status = ref.status === null ? env.i18n.t("info.gone") : statusLabel(env.i18n, ref.status);
  return h(
    "button",
    {
      class: "mpw-ref",
      attrs: { type: "button", "data-task": ref.key, "aria-label": `${ref.title}, ${status}`, ...fid(`ref:${ref.key}`) },
      on: ref.status === null ? {} : { click: () => env.nav.openTask(ref.key, `ref:${ref.key}`) },
    },
    h("span", { class: "mpw-code" }, label),
    h("span", { class: ref.status === "done" ? "mpw-ref__status mpw-ref__status--done" : "mpw-ref__status" }, status),
  );
}

function kv(env: Env, label: string, value: string): DomNode {
  const { h } = env.dom;
  return h("div", { class: "mpw-kv" }, h("dt", {}, label), h("dd", {}, value));
}

function info(env: Env, detail: TaskDetail): DomNode {
  const { h } = env.dom;
  const { i18n, now } = env;
  const status = detail.status;
  const rows: DomNode[] = [];
  if (detail.importance !== null) {
    rows.push(kv(env, i18n.t("info.importance"), i18n.t("info.importance.value", { level: i18n.number(detail.importance) })));
  }
  if (status !== null && detail.since_ms !== null) {
    rows.push(kv(env, i18n.t("info.since", { status: statusLabel(i18n, status) }), formatDuration(i18n, now - detail.since_ms)));
  }
  if (detail.owner !== null) {
    rows.push(kv(env, i18n.t("info.owner"), detail.owner));
  }
  if (detail.environment !== null) {
    rows.push(kv(env, i18n.t("info.environment"), detail.environment));
  }
  return h(
    "aside",
    { class: "ui2-aside mpw-info", attrs: { "aria-labelledby": "mpw-info" } },
    h("h2", { class: "ui2-h3", attrs: { id: "mpw-info" } }, i18n.t("info.title")),
    h("dl", { class: "mpw-facts" }, ...rows),
    h(
      "div",
      { class: "mpw-info__group" },
      h("h3", { class: "mpw-info__label" }, i18n.t("info.prerequisites")),
      detail.prerequisites.length === 0
        ? h("p", { class: "mpw-meta" }, i18n.t("info.prerequisites.none"))
        : h("div", { class: "mpw-refs" }, ...detail.prerequisites.map((ref) => refRow(env, ref))),
    ),
    h(
      "div",
      { class: "mpw-info__group" },
      h("h3", { class: "mpw-info__label" }, i18n.t("info.opens")),
      detail.opens.length === 0
        ? h("p", { class: "mpw-meta" }, i18n.t("info.opens.none"))
        : h("div", { class: "mpw-refs" }, ...detail.opens.map((ref) => refRow(env, ref))),
    ),
    h(
      "div",
      { class: "mpw-info__group" },
      h("h3", { class: "mpw-info__label" }, i18n.t("info.lock")),
      h("p", { class: "mpw-meta" }, detail.lock ?? i18n.t("info.lock.none")),
    ),
    technicalDetails(env.dom, i18n.t("info.technical"), [
      { label: i18n.t("info.technical.key"), value: detail.key },
      { label: i18n.t("info.technical.ruleset"), value: detail.ruleset_hash },
    ]),
  );
}

export function renderTask(env: Env, detail: TaskDetail): DomNode[] {
  const { h } = env.dom;
  const { i18n } = env;
  const steps = stepsOf(detail.status);
  const lead = detail.summary;
  const body = paragraphs(detail.body).filter((line) => line !== lead);
  const done = detail.acceptance.filter((item) => item.done).length;

  const header = h(
    "div",
    { class: "mpw-head" },
    h("span", { class: "mpw-code" }, codeOf(detail.key)),
    h("h1", { class: "ui2-h1", attrs: { id: "mpw-title", tabindex: -1, "data-heading": "true" } }, detail.title),
    lead === "" ? null : h("p", { class: "ui2-lead" }, lead),
  );
  const stepList = h(
    "ol",
    { class: "mpw-steps", attrs: { "aria-label": i18n.t("detail.steps") } },
    ...steps.map((step) =>
      h(
        "li",
        {
          class: step === detail.status ? "mpw-step mpw-step--current" : "mpw-step",
          attrs: step === detail.status ? { "aria-current": "step", "data-step": step } : { "data-step": step },
        },
        statusLabel(i18n, step),
        step === detail.status ? h("span", { class: "mpw-visually-hidden" }, ` (${i18n.t("detail.current")})`) : null,
      ),
    ),
  );
  const warnings =
    detail.status === null ? [] : warningTags(env, { status: detail.status, warnings: detail.warnings });
  const acceptance = card(
    env.dom,
    {
      title: i18n.t("detail.acceptance"),
      titleId: "mpw-acceptance",
      ...(detail.acceptance.length === 0 ? {} : { subtitle: `${done} / ${detail.acceptance.length}` }),
    },
    detail.acceptance.length === 0
      ? h("p", { class: "mpw-meta" }, i18n.t("detail.acceptance.empty"))
      : h(
          "ul",
          { class: "mpw-checks" },
          ...detail.acceptance.map((item) =>
            h(
              "li",
              { class: item.done ? "mpw-check mpw-check--done" : "mpw-check", attrs: { "data-done": String(item.done) } },
              h("span", { class: "mpw-check__box", attrs: { "aria-hidden": "true" } }, item.done ? "✓" : ""),
              h("span", {}, item.text),
              h("span", { class: "mpw-visually-hidden" }, ` (${item.done ? i18n.t("detail.acceptance.done") : i18n.t("detail.acceptance.todo")})`),
            ),
          ),
        ),
    detail.acceptance.length === 0 ? null : h("p", { class: "mpw-meta" }, i18n.t("detail.acceptance.note")),
  );
  const rules = card(
    env.dom,
    {
      title: i18n.t("detail.rules"),
      titleId: "mpw-task-rules",
      headerAction: button(env.dom, {
        label: i18n.t("detail.rules.open"),
        variant: "ghost",
        size: "sm",
        attrs: fid("task-rules"),
        onClick: () => env.nav.openRules(detail.project, "task-rules"),
      }),
    },
    detail.rules.length === 0
      ? h("p", { class: "mpw-meta" }, i18n.t("detail.rules.empty"))
      : h(
          "ul",
          { class: "mpw-rule-list" },
          ...detail.rules.map((rule) =>
            h(
              "li",
              { class: "mpw-rule", attrs: { "data-rule": rule.key } },
              h("span", { class: "mpw-code" }, rule.clause ?? codeOf(rule.key)),
              h("span", {}, rule.title),
              rule.scope === "task" ? tag(env.dom, i18n.t("detail.rules.task")) : null,
            ),
          ),
        ),
    h("p", { class: "mpw-meta" }, i18n.t("detail.rules.note")),
  );
  const main = h(
    "div",
    { class: "mpw-stack mpw-main-col" },
    header,
    h("div", { class: "mpw-row-tags" }, stepList, detail.status === null ? null : statusTag(env, detail.status), ...warnings),
    detail.last_note === null
      ? null
      : h("p", { class: "mpw-meta", attrs: { "data-note": "true" } }, `${i18n.t("detail.note")}: ${detail.last_note}`),
    body.length === 0
      ? null
      : card(env.dom, { title: i18n.t("detail.details"), titleId: "mpw-body" }, ...body.map((line) => h("p", { class: "mpw-text" }, line))),
    acceptance,
    rules,
    emptyState(env.dom, { title: i18n.t("detail.history.title"), body: i18n.t("detail.history.body") }),
  );
  return [h("div", { class: "mpw-split mpw-split--task" }, main, info(env, detail))];
}

export function notFound(env: Env): DomNode {
  return emptyState(env.dom, {
    title: env.i18n.t("detail.notFound.title"),
    body: env.i18n.t("detail.notFound.body"),
  });
}
