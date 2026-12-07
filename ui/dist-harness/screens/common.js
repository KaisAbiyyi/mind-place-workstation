import { codeOf, describeWarning, formatAge, formatDuration, statusLabel } from "../format.js";
import { tag } from "../kit/primitives.js";
/** A page heading the app moves focus to after navigating. */
export function heading(env, level, id, text, className = "ui2-h1") {
    return env.dom.h(level, { class: className, attrs: { id, tabindex: -1, "data-heading": "true" } }, text);
}
/** `data-fid` marks an element focus can be restored to after a redraw or a Back. */
export function fid(key) {
    return { "data-fid": key };
}
const HOT_STATUSES = ["review", "blocked"];
export function warningTags(env, task) {
    return task.warnings.map((warning) => {
        const { tag: word, detail } = describeWarning(env.i18n, warning, task.status);
        return env.dom.h("span", { class: "ui2-tag ui2-tag-warn", attrs: { title: detail, "data-warning": warning.code } }, word, env.dom.h("span", { class: "mpw-visually-hidden" }, `: ${detail}`));
    });
}
export function statusTag(env, status) {
    return tag(env.dom, statusLabel(env.i18n, status), HOT_STATUSES.includes(status) ? "warn" : "default");
}
/** The facts that matter for a task's status, as one quiet line. */
export function taskFacts(env, task) {
    const { i18n, now } = env;
    const facts = [];
    if (task.owner !== null) {
        facts.push(i18n.t("task.meta.owner", { owner: task.owner }));
    }
    if (task.since_ms !== null && task.status !== "ready" && task.status !== "done") {
        facts.push(i18n.t("task.meta.since", {
            status: statusLabel(i18n, task.status),
            age: formatDuration(i18n, now - task.since_ms),
        }));
    }
    if (task.status === "ready" && task.owner === null && task.since_ms !== null) {
        facts.push(i18n.t("task.meta.free", { age: formatDuration(i18n, now - task.since_ms) }));
    }
    if (task.status === "done" && task.completed_at_ms !== null) {
        facts.push(i18n.t("task.meta.finished", { age: formatAge(i18n, task.completed_at_ms, now) }));
    }
    if (task.open_questions > 0) {
        facts.push(i18n.t("task.meta.questions", { count: task.open_questions }));
    }
    if (task.depends_on.length > 0 && task.status === "blocked") {
        facts.push(i18n.t("task.meta.waiting", { count: task.depends_on.length }));
    }
    return facts.join(" · ");
}
export { codeOf };
