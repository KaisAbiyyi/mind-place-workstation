import { button } from "../kit/primitives.ts";
import type { ChatProvider, ProjectChatClient } from "../types.ts";
import type { Env } from "./common.ts";

/** Conversation state stays in this project view and can only send operator-entered text. */
export function projectChat(env: Env, project: string, client: ProjectChatClient) {
  const { dom, i18n: { t } } = env;
  const { h } = dom;
  const root = h("details", { class: "mpw-actions" });
  const panel = h("div", { class: "mpw-stack" });
  const alert = h("p", { class: "mpw-meta", attrs: { role: "status" } });
  const messages = h("div", { class: "mpw-stack", attrs: { role: "log" } });
  const password = Object.assign(h("input", { attrs: { type: "password", autocomplete: "off" } }), { value: "" });
  let token = "";
  let disposed = false;
  let busy = false;
  const history: { role: "user" | "assistant"; text: string }[] = [];
  const label = (name: string, control: ReturnType<typeof h>) =>
    h("label", { class: "mpw-action-field" }, h("span", {}, name), control);
  const error = (failure: unknown) => t("action.failure", { message: String(failure) });
  const action = (label: string, operation: () => Promise<void>) =>
    button(dom, { label, variant: "secondary", onClick: () => {
      if (busy || disposed) return;
      busy = true;
      alert.textContent = "";
      void operation().catch((failure: unknown) => {
        if (!disposed) alert.textContent = error(failure);
      }).finally(() => { busy = false; });
    } });

  function form(providers: readonly ChatProvider[]): void {
    if (providers.length === 0) {
      alert.textContent = t("chat.empty");
      return;
    }
    const provider = Object.assign(h("select", {}, ...providers.map((id) =>
      h("option", { attrs: { value: id } }, id === "anthropic" ? "Anthropic" : "OpenAI"))), { value: providers[0] ?? "" });
    const model = Object.assign(h("input", { attrs: { type: "text", maxlength: 128 } }), { value: "" });
    const effort = Object.assign(h("select", {},
      h("option", { attrs: { value: "" } }, t("action.default")),
      ...(["low", "medium", "high"] as const).map((level) =>
        h("option", { attrs: { value: level } }, t(`action.${level}`)))), { value: "" });
    const prompt = Object.assign(h("textarea", { attrs: { rows: 3, maxlength: 3000 } }), { value: "" });
    panel.replaceChildren(label(t("action.runner"), provider), label(t("action.model"), model),
      label(t("action.effort"), effort), messages, label(t("chat.prompt"), prompt),
      action(t("chat.send"), async () => {
        const text = prompt.value.trim();
        if (!text) return;
        const context = history.slice(-6).map(({ role, text }) => ({ role, text: text.slice(0, 750) }));
        const job = await client.start(token, {
          project, provider: provider.value as ChatProvider, model: model.value.trim(),
          ...(effort.value ? { effort: effort.value } : {}),
          prompt: context.length ? JSON.stringify({ history: context, user: text }) : text,
        });
        if (disposed) return;
        prompt.value = "";
        history.push({ role: "user", text });
        messages.append(h("p", { class: "mpw-text" }, h("strong", {}, t("chat.you")), " ", text));
        alert.textContent = t("chat.pending");
        while (!disposed) {
          const result = await client.result(token, job.id);
          if (disposed) return;
          if (result.status === "failed") throw new Error(result.message);
          if (result.status === "done") {
            const reply = result.text.slice(0, 16000);
            history.push({ role: "assistant", text: reply });
            messages.append(h("p", { class: "mpw-text" }, h("strong", {}, t("chat.agent")), " ", reply));
            if (history.length > 6) history.splice(0, history.length - 6);
            alert.textContent = "";
            return;
          }
          await new Promise((resolve) => setTimeout(resolve, 850));
        }
      }));
  }

  const host = env.credential;
  panel.append(...(host === undefined ? [label(t("action.token"), password)] : []), action(t("action.unlock"), async () => {
    token = (host === undefined ? password.value : await host()).trim();
    const providers = await client.providers(token);
    if (!disposed) {
      password.value = "";
      form(providers);
    }
  }));
  root.append(h("summary", {}, t("chat.open")), panel, alert);
  return {
    node: root,
    destroy() {
      disposed = true;
      token = "";
      password.value = "";
    },
  };
}
