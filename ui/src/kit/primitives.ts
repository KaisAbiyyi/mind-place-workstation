/**
 * The Mind Place UI2 primitives MPW uses, ported onto the small `Dom` builder so they work in
 * the browser and in the tests' fake DOM alike. The class names are UI2's own (`ui2-*`):
 * inside Mind Place the host stylesheet is the one that applies, and `./primitives.css`
 * (vendored) is what the dev harness uses. Source: `src/ui2/ui-kit/primitives.ts` at the
 * commit named in the CSS headers. Text only ever goes in with `textContent`.
 */
import type { Child, Dom, DomEvent, DomNode } from "../dom.ts";

export type Tone = "default" | "ok" | "warn";

export interface ButtonOptions {
  readonly label: string;
  readonly variant?: "primary" | "secondary" | "ghost";
  readonly size?: "md" | "sm";
  readonly disabled?: boolean;
  readonly busy?: boolean;
  readonly attrs?: Readonly<Record<string, string | number | undefined>>;
  readonly onClick?: (event: DomEvent) => void;
}

export function button(dom: Dom, options: ButtonOptions): DomNode {
  const classes = ["ui2-btn"];
  if (options.variant === "primary") {
    classes.push("ui2-btn-primary");
  } else if (options.variant === "ghost") {
    classes.push("ui2-btn-ghost");
  }
  if (options.size === "sm") {
    classes.push("ui2-btn-sm");
  }
  return dom.h(
    "button",
    {
      class: classes.join(" "),
      attrs: {
        type: "button",
        ...(options.disabled === true ? { disabled: "" } : {}),
        ...(options.busy === true ? { "aria-busy": "true" } : {}),
        ...options.attrs,
      },
      on: options.onClick === undefined ? {} : { click: options.onClick },
    },
    dom.h("span", {}, options.label),
  );
}

export function tag(dom: Dom, label: string, tone: Tone = "default", attrs: Readonly<Record<string, string>> = {}): DomNode {
  const className = tone === "ok" ? "ui2-tag ui2-tag-ok" : tone === "warn" ? "ui2-tag ui2-tag-warn" : "ui2-tag";
  return dom.h("span", { class: className, attrs }, label);
}

export interface ListRowOptions {
  readonly title: string;
  readonly meta?: string | undefined;
  readonly tags?: readonly DomNode[];
  /** Makes the row a button that opens something. */
  readonly onClick?: () => void;
  readonly attrs?: Readonly<Record<string, string | number | undefined>>;
}

export function listRow(dom: Dom, options: ListRowOptions): DomNode {
  const { h } = dom;
  const main = h(
    "div",
    { class: "ui2-list-row-main" },
    h("span", { class: "ui2-list-row-title" }, options.title),
    options.meta === undefined || options.meta === ""
      ? null
      : h("span", { class: "ui2-list-row-meta" }, options.meta),
  );
  const tags = options.tags ?? [];
  const end = tags.length === 0 ? null : h("div", { class: "ui2-list-row-end" }, ...tags);
  const clickable = options.onClick !== undefined;
  const onClick = options.onClick;
  return h(
    clickable ? "button" : "div",
    {
      class: "ui2-list-row",
      attrs: { ...(clickable ? { type: "button" } : {}), ...options.attrs },
      on: onClick === undefined ? {} : { click: () => onClick() },
    },
    main,
    end,
  );
}

export function listCard(dom: Dom, rows: readonly DomNode[], attrs: Readonly<Record<string, string>> = {}): DomNode {
  return dom.h("div", { class: "ui2-list-card", attrs }, ...rows);
}

export interface CardOptions {
  readonly title?: string;
  readonly titleId?: string;
  readonly subtitle?: string;
  readonly headerAction?: DomNode;
  readonly level?: "h2" | "h3";
}

export function card(dom: Dom, options: CardOptions, ...body: Child[]): DomNode {
  const { h } = dom;
  const head =
    options.title === undefined
      ? null
      : h(
          "div",
          { class: "ui2-card-head" },
          h(
            "div",
            { class: "ui2-stack-sm" },
            h(
              options.level ?? "h2",
              { class: "ui2-h3", attrs: { ...(options.titleId === undefined ? {} : { id: options.titleId }) } },
              options.title,
            ),
            options.subtitle === undefined ? null : h("p", { class: "ui2-field-hint" }, options.subtitle),
          ),
          options.headerAction,
        );
  return h(
    "section",
    { class: "ui2-card", attrs: options.titleId === undefined ? {} : { "aria-labelledby": options.titleId } },
    head,
    h("div", { class: "ui2-stack" }, ...body),
  );
}

export interface SegmentedOptions<T extends string> {
  readonly ariaLabel: string;
  readonly options: readonly { readonly value: T; readonly label: string }[];
  readonly value: T;
  readonly onChange: (value: T) => void;
}

/** A radio group; arrow keys move and select, as in UI2. */
export function segmented<T extends string>(dom: Dom, config: SegmentedOptions<T>): DomNode {
  const { h } = dom;
  const buttons: DomNode[] = [];
  const group = h("div", {
    class: "ui2-seg",
    attrs: { role: "radiogroup", "aria-label": config.ariaLabel },
  });
  config.options.forEach((option, index) => {
    const current = option.value === config.value;
    const step = (delta: number): void => {
      const next = (index + delta + config.options.length) % config.options.length;
      const target = config.options[next];
      if (target !== undefined) {
        config.onChange(target.value);
        buttons[next]?.focus();
      }
    };
    const item = h(
      "button",
      {
        class: "ui2-seg-btn",
        attrs: {
          type: "button",
          role: "radio",
          "aria-checked": String(current),
          tabindex: current ? 0 : -1,
          "data-value": option.value,
          "data-fid": `seg-${option.value}`,
        },
        on: {
          click: () => config.onChange(option.value),
          keydown: (event: DomEvent) => {
            if (event.key === "ArrowRight" || event.key === "ArrowDown") {
              event.preventDefault();
              step(1);
            } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
              event.preventDefault();
              step(-1);
            }
          },
        },
      },
      option.label,
    );
    buttons.push(item);
  });
  group.append(...buttons);
  return group;
}

export interface BannerOptions {
  readonly tone?: "neutral" | "warn" | "danger";
  readonly title: string;
  readonly message: string;
  readonly actionLabel?: string;
  readonly onAction?: () => void;
}

export function banner(dom: Dom, options: BannerOptions): DomNode {
  const { h } = dom;
  const tone = options.tone ?? "neutral";
  const className = tone === "warn" ? "ui2-banner ui2-banner-warn" : tone === "danger" ? "ui2-banner ui2-banner-danger" : "ui2-banner";
  return h(
    "div",
    { class: className, attrs: { role: tone === "neutral" ? "status" : "alert" } },
    h(
      "div",
      { class: "ui2-banner-body" },
      h("p", { class: "ui2-banner-title" }, options.title),
      h("p", { class: "ui2-banner-text" }, options.message),
    ),
    options.actionLabel !== undefined && options.onAction !== undefined
      ? button(dom, { label: options.actionLabel, variant: "secondary", size: "sm", onClick: () => options.onAction?.() })
      : null,
  );
}

export interface EmptyStateOptions {
  readonly title: string;
  readonly body: string;
  readonly actionLabel?: string;
  readonly onAction?: () => void;
}

export function emptyState(dom: Dom, options: EmptyStateOptions): DomNode {
  const { h, svg } = dom;
  return h(
    "div",
    { class: "ui2-empty" },
    svg(
      "svg",
      { attrs: { width: 24, height: 24, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", "stroke-width": 2, "aria-hidden": "true" } },
      svg("circle", { attrs: { cx: 12, cy: 12, r: 9 } }),
    ),
    h("h3", { class: "ui2-empty-title" }, options.title),
    h("p", { class: "ui2-empty-body" }, options.body),
    options.actionLabel !== undefined && options.onAction !== undefined
      ? button(dom, { label: options.actionLabel, variant: "secondary", size: "sm", onClick: () => options.onAction?.() })
      : null,
  );
}

/** Identifiers live only in here, closed until asked for (UI-PRINCIPLES §4 step 6). */
export function technicalDetails(
  dom: Dom,
  summary: string,
  entries: readonly { readonly label: string; readonly value: string }[],
): DomNode {
  const { h } = dom;
  return h(
    "details",
    { class: "ui2-tech-details", attrs: { "data-technical": "true" } },
    h("summary", { class: "ui2-tech-summary" }, summary),
    h(
      "dl",
      { class: "ui2-tech-list" },
      ...entries.map((entry) =>
        h(
          "div",
          { class: "ui2-tech-row" },
          h("dt", { class: "ui2-tech-key" }, entry.label),
          h("dd", { class: "mpw-dd" }, h("code", { class: "ui2-tech-code" }, entry.value)),
        ),
      ),
    ),
  );
}
