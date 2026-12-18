import { card } from "../kit/primitives.ts";
import type { DesktopHost } from "../types.ts";
import type { WorkspaceClient } from "../workspace-types.ts";
import type { Env } from "./common.ts";
import { panel, type Gate, type Panel } from "./panel.ts";

export const SETTINGS_TABS = ["agent", "data", "eval", "about"] as const;
export type SettingsTab = (typeof SETTINGS_TABS)[number];

/** Settings › Lokasi data: where MPW keeps its own data, and how to use another place. */
export function dataSettings(env: Env, gate: Gate, api: WorkspaceClient, desktop: DesktopHost | undefined): Panel {
  const { h } = env.dom;
  const { t } = env.i18n;
  const change = desktop?.changeHome;
  return panel(env, gate, {
    pollMs: 0,
    load: (token) => api.settings(token),
    draw: (settings, ui) => [
      card(
        env.dom,
        { title: t("settings.data"), titleId: "mpw-settings-data", subtitle: t("settings.data.lead") },
        h("p", { class: "mpw-text" }, h("code", { class: "mpw-code", attrs: { "data-home": "true" } }, settings.home)),
        h("p", { class: "mpw-meta" }, t("settings.data.change.lead")),
        change === undefined
          ? h("p", { class: "mpw-meta" }, t("settings.data.browser"))
          : h(
              "div",
              { class: "mpw-row-tags" },
              ui.button("home-change", {
                label: t("settings.data.change"),
                onClick: () =>
                  ui.act(async () => {
                    const next = await change();
                    ui.say(next === null ? "" : t("settings.data.changed", { path: next }));
                  }),
              }),
            ),
      ),
    ],
  });
}

/** Settings › Tentang: the version, and where the daemon answers. */
export function aboutSettings(env: Env, gate: Gate, api: WorkspaceClient): Panel {
  const { h } = env.dom;
  const { t } = env.i18n;
  return panel(env, gate, {
    pollMs: 0,
    load: (token) => api.settings(token),
    draw: (settings) => [
      card(
        env.dom,
        { title: t("settings.about"), titleId: "mpw-settings-about" },
        h(
          "dl",
          { class: "mpw-facts" },
          h("dt", {}, t("settings.version")),
          h("dd", {}, settings.version),
          h("dt", {}, t("settings.daemon")),
          h("dd", {}, h("code", { class: "mpw-code" }, settings.daemon)),
        ),
      ),
    ],
  });
}
