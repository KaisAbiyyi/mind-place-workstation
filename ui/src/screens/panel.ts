import { keepScroll, type Child, type DomNode } from "../dom.ts";
import { banner, button, type ButtonOptions } from "../kit/primitives.ts";
import { fid, type Env } from "./common.ts";

/** What the daemon said, without the request line the client puts in front of it. */
export function reasonOf(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  return /^Daemon request \S+ failed with status \d+: ([\s\S]+)$/.exec(text)?.[1] ?? text;
}

function refused(error: unknown): boolean {
  return /failed with status 40[13]\b/.test(String(error)) && /token|credential|authori/i.test(String(error));
}

/**
 * The operator token, shared by every screen of one mount. The desktop app supplies it; in a
 * plain browser it is typed once. It lives in this closure only.
 */
export interface Gate {
  /** Whether a call can be made without asking the owner for the token first. */
  open(): boolean;
  run<T>(operation: (token: string) => Promise<T>): Promise<T>;
  /** The form that asks for the token. */
  form(env: Env): DomNode;
  onOpen(listener: () => void): () => void;
  current(): Promise<string>;
}

export function createGate(credential: (() => Promise<string>) | undefined): Gate {
  let token: string | null = null;
  const listeners = new Set<() => void>();
  const current = async (): Promise<string> => {
    if (token === null) {
      if (credential === undefined) {
        throw new Error("the operator token is needed");
      }
      token = (await credential()).trim();
    }
    return token;
  };
  return {
    open: () => credential !== undefined || token !== null,
    current,
    async run(operation) {
      const used = await current();
      try {
        return await operation(used);
      } catch (error) {
        if (!refused(error)) {
          throw error;
        }
        if (token === used) {
          token = null;
        }
        // A restarted daemon has a new token; the app can hand it over without a question.
        if (credential === undefined) {
          throw error;
        }
        return operation(await current());
      }
    },
    form(env) {
      const { h } = env.dom;
      const { t } = env.i18n;
      const input = Object.assign(
        h("input", { class: "ui2-input", attrs: { type: "password", autocomplete: "off", ...fid("gate-token") } }),
        { value: "" },
      );
      const submit = (): void => {
        const typed = input.value.trim();
        input.value = "";
        if (typed !== "") {
          token = typed;
          for (const listener of [...listeners]) listener();
        }
      };
      return h(
        "form",
        {
          class: "ui2-card mpw-form",
          attrs: { "data-gate": "true" },
          on: {
            submit: (event) => {
              event.preventDefault();
              submit();
            },
          },
        },
        h("p", { class: "mpw-meta" }, t("gate.lead")),
        field(env, t("action.token"), input),
        h("div", { class: "mpw-row-tags" }, button(env.dom, { label: t("action.unlock"), variant: "primary", onClick: submit })),
      );
    },
    onOpen(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

// ------------------------------------------------------------ form controls

export function field(env: Env, label: string, control: DomNode, hint?: string): DomNode {
  const { h } = env.dom;
  return h(
    "label",
    { class: "ui2-field" },
    h("span", { class: "ui2-field-label" }, label),
    control,
    hint === undefined ? null : h("span", { class: "ui2-field-hint" }, hint),
  );
}

export type Control = DomNode & { value: string };

export function textInput(env: Env, id: string, value = "", attrs: Readonly<Record<string, string>> = {}): Control {
  return Object.assign(
    env.dom.h("input", { class: "ui2-input", attrs: { type: "text", autocomplete: "off", spellcheck: "false", ...fid(id), ...attrs } }),
    { value },
  );
}

export function textArea(env: Env, id: string, value = "", rows = 4): Control {
  return Object.assign(env.dom.h("textarea", { class: "ui2-input", attrs: { rows, ...fid(id) } }), { value });
}

export interface Choice {
  readonly value: string;
  readonly label: string;
  readonly disabled?: boolean;
}

/** A select whose choices can be replaced without losing the one picked. */
export function selectInput(env: Env, id: string, onChange?: (value: string) => void): Control & { choices(items: readonly Choice[], wanted?: string): void } {
  const { h } = env.dom;
  const control: Control = Object.assign(h("select", { class: "ui2-input", attrs: fid(id) }), { value: "" });
  if (onChange !== undefined) {
    control.addEventListener("change", () => onChange(control.value));
  }
  return Object.assign(control, {
    choices(items: readonly Choice[], wanted = control.value): void {
      control.replaceChildren(
        ...items.map((item) => h("option", { attrs: { value: item.value, ...(item.disabled === true ? { disabled: "" } : {}) } }, item.label)),
      );
      const usable = items.filter((item) => item.disabled !== true);
      control.value = (usable.find((item) => item.value === wanted) ?? usable[0])?.value ?? "";
    },
  });
}

export function checkbox(env: Env, id: string, label: string, checked = false, onChange?: (on: boolean) => void): { node: DomNode; on(): boolean; set(on: boolean): void } {
  const { h } = env.dom;
  const box = Object.assign(h("input", { attrs: { type: "checkbox", ...fid(id) } }), { checked });
  box.addEventListener("change", () => onChange?.(box.checked));
  return {
    node: h("label", { class: "mpw-choice" }, box, h("span", {}, label)),
    on: () => box.checked,
    set: (on) => {
      box.checked = on;
    },
  };
}

// ------------------------------------------------------------ panel

export interface Panel {
  readonly node: DomNode;
  /** Draws again from the data at hand, after a local choice. */
  redraw(): void;
  /** Asks the daemon again now. */
  reload(): Promise<void>;
  /** One action at a time: buttons are off while it runs, and a failure is said in words. */
  act(operation: (token: string) => Promise<void>): void;
  /** A button for `act`; off while an action runs. */
  button(id: string, options: ButtonOptions): DomNode;
  /** One line about what just happened. */
  say(text: string): void;
  busy(): boolean;
  destroy(): void;
}

export interface PanelOptions<T> {
  readonly load: (token: string) => Promise<T>;
  readonly draw: (data: T, panel: Panel) => Child[];
  /** Shown from the start, before any answer: the heading that takes the focus. */
  readonly head?: () => Child[];
  /** `0` asks once, and again only after an action. */
  readonly pollMs: number;
}

/** A part of the page with its own data, which refreshes without losing what is being typed. */
export function panel<T>(env: Env, gate: Gate, options: PanelOptions<T>): Panel {
  const { h } = env.dom;
  const { t } = env.i18n;
  const body = h("div", { class: "mpw-stack" });
  const status = h("p", { class: "mpw-meta", attrs: { role: "status", "data-panel-status": "true" } });
  const node = h("div", { class: "mpw-stack" }, ...(options.head?.() ?? []), body, status);
  let data: T | null = null;
  let signature = "";
  let failure: string | null = null;
  let dead = false;
  let running = false;
  let turn = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function draw(): void {
    if (dead) {
      return;
    }
    const active = env.active();
    const id = active !== null && node.contains?.(active) === true ? active.getAttribute("data-fid") : null;
    const restoreScroll = keepScroll(body);
    const parts: Child[] = [];
    if (!gate.open()) {
      parts.push(failure === null ? null : h("p", { class: "mpw-error", attrs: { role: "alert" } }, failure), gate.form(env));
    } else {
      if (failure !== null) {
        parts.push(banner(env.dom, {
          tone: data === null ? "danger" : "warn",
          title: t(data === null ? "state.errorTitle" : "state.staleTitle"),
          message: failure,
          actionLabel: t("state.retry"),
          onAction: () => void reload(),
        }));
      }
      if (data !== null) {
        parts.push(...options.draw(data, self));
      } else if (failure === null) {
        parts.push(h("p", { class: "mpw-loading", attrs: { role: "status" } }, t("state.loading")));
      }
    }
    body.replaceChildren(...parts.filter((part) => part !== null && part !== undefined && part !== false));
    restoreScroll();
    if (id !== null && active !== null) {
      if (node.contains?.(active) === true) {
        active.focus();
      } else {
        node.querySelector(`[data-fid="${id}"]`)?.focus();
      }
    }
    node.setAttribute("data-empty", String(parts.length === 0 && (status.textContent ?? "") === ""));
    if (data !== null) {
      env.drawn();
    }
  }

  async function reload(): Promise<void> {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
    if (dead || !gate.open()) {
      draw();
      return;
    }
    const mine = ++turn;
    let next = data;
    let problem: string | null = null;
    try {
      next = await gate.run(options.load);
    } catch (error) {
      problem = reasonOf(error);
    }
    if (dead || mine !== turn) {
      return;
    }
    const now = JSON.stringify([next, problem]);
    data = next;
    failure = problem;
    if (now !== signature) {
      signature = now;
      draw();
    }
    if (options.pollMs > 0) {
      timer = setTimeout(() => void reload(), options.pollMs);
    }
  }

  const self: Panel = {
    node,
    redraw: draw,
    reload,
    act(operation) {
      if (running || dead) {
        return;
      }
      running = true;
      status.textContent = t("panel.working");
      draw();
      let said = "";
      gate.run(operation)
        .catch((error: unknown) => {
          said = t("action.failure", { message: reasonOf(error) });
        })
        .then(() => {
          running = false;
          if (dead) {
            return;
          }
          if (said !== "" || status.textContent === t("panel.working")) {
            status.textContent = said;
          }
          signature = "";
          return reload();
        })
        .catch(() => undefined);
    },
    button: (id, config) =>
      button(env.dom, { size: "sm", ...config, disabled: running || config.disabled === true, attrs: { ...config.attrs, ...fid(id) } }),
    say(text) {
      status.textContent = text;
    },
    busy: () => running,
    destroy() {
      dead = true;
      forget();
      if (timer !== undefined) clearTimeout(timer);
    },
  };
  const forget = gate.onOpen(() => void reload());
  draw();
  void reload();
  return self;
}
