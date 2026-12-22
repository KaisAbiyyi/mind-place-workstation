import type { DomEvent, DomNode } from "../dom.ts";
import { fid, type Env } from "../screens/common.ts";
import type { TerminalChunk } from "../workspace-types.ts";
import { keyBytes, pasteBytes } from "./keys.ts";
import { runsOf, Screen, type Run, type Style } from "./vt.ts";

export interface TerminalIo {
  read(offset: number, waitMs: number): Promise<TerminalChunk>;
  send(data: string): Promise<unknown>;
  resize(cols: number, rows: number): Promise<unknown>;
}

export interface TerminalView {
  readonly node: DomNode;
  focus(): void;
  destroy(): void;
}

export interface TerminalOptions {
  readonly label: string;
  /** Called once, when the program has ended and all of its output is drawn. */
  readonly onExit?: (code: number | null) => void;
}

const WAIT_MS = 1_000;
const IDLE_MS = 40;
const RETRY_MS = 1_500;
const MAX_FAILURES = 5;
const KEEP_LINES = 2_000;
const MAX_SEND = 8_000;

function classes(style: Style): string {
  const names: string[] = [];
  if (style.fg !== "default") names.push(`mpw-ink-${style.fg}`);
  if (style.bg !== "default") names.push("mpw-ink--filled");
  for (const flag of ["bold", "dim", "italic", "underline", "strike", "inverse", "hidden"] as const) {
    if (style[flag]) names.push(`mpw-ink--${flag}`);
  }
  return names.join(" ");
}

/**
 * The provider's own terminal, drawn as it is: keys and pastes go to the program unchanged and
 * the page answers nothing by itself. F6 moves the focus on, because Tab belongs to the program.
 */
export function terminalView(env: Env, io: TerminalIo, options: TerminalOptions): TerminalView {
  const { h } = env.dom;
  const { t } = env.i18n;
  let screen: Screen | null = null;
  let decoder = new TextDecoder("utf-8");
  let dead = false;
  let ended = false;
  let offset = 0;
  let failures = 0;
  let seen = 0;
  let drawn: string[] = [];
  let rowNodes: DomNode[] = [];
  let timer: ReturnType<typeof setTimeout> | undefined;
  let sizeTimer: ReturnType<typeof setTimeout> | undefined;
  let queue = "";
  let sending = false;
  let wantedSize = "";

  const probe = h("span", { class: "mpw-term__probe", attrs: { "aria-hidden": "true" } }, "MMMMMMMMMM");
  const history = h("div", { class: "mpw-term__history" });
  const grid = h("div", { class: "mpw-term__grid" });
  const scroller = h("div", { class: "mpw-term__scroll", attrs: { "data-keep-scroll": "true" } }, history, grid);
  const input = Object.assign(
    h("textarea", {
      class: "mpw-term__input",
      attrs: {
        rows: 1, autocomplete: "off", autocapitalize: "off", autocorrect: "off", spellcheck: "false",
        "aria-label": options.label, "data-terminal-input": "true", ...fid("terminal"),
      },
    }),
    { value: "" },
  );
  const note = h("p", { class: "mpw-meta", attrs: { role: "status", "data-terminal-note": "true" } });
  const box = h("div", { class: "mpw-term", attrs: { "data-terminal": "true" } }, probe, scroller, input);
  const after = h("p", { class: "mpw-meta", attrs: { tabindex: -1 } }, t("term.hint"));
  const node = h("div", { class: "mpw-term-wrap" }, box, note, after);

  // ------------------------------------------------------------ drawing

  function span(run: Run): DomNode | string {
    const name = [classes(run.style), run.cursor ? "mpw-term__cursor" : ""].filter((part) => part !== "").join(" ");
    return name === "" ? run.text : h("span", { class: name }, run.text);
  }

  function fillRow(row: DomNode, runs: readonly Run[]): void {
    row.replaceChildren(...(runs.length === 0 ? ["\u00a0"] : runs.map(span)));
  }

  function draw(): void {
    if (screen === null) {
      return;
    }
    const shown = scroller.clientHeight ?? 0;
    const atEnd = (scroller.scrollHeight ?? 0) - (scroller.scrollTop ?? 0) - shown < 24;
    const fresh = screen.scrolled - seen;
    if (screen.scrollback.length === 0) {
      history.replaceChildren();
    } else if (fresh > 0) {
      const lines = screen.scrollback.slice(-Math.min(fresh, KEEP_LINES));
      const nodes = lines.map((line) => {
        const row = h("div", { class: "mpw-term__row" });
        fillRow(row, runsOf(line));
        return row;
      });
      past.push(...nodes);
      if (past.length > KEEP_LINES * 1.25) {
        past = past.slice(-KEEP_LINES);
        history.replaceChildren(...past);
      } else {
        history.append(...nodes);
      }
    }
    if (screen.scrollback.length === 0) {
      past = [];
    }
    seen = screen.scrolled;
    if (rowNodes.length !== screen.rows) {
      rowNodes = Array.from({ length: screen.rows }, () => h("div", { class: "mpw-term__row" }));
      drawn = [];
      grid.replaceChildren(...rowNodes);
    }
    rowNodes.forEach((row, y) => {
      const runs = screen?.runs(y) ?? [];
      const key = runs.map((run) => `${classes(run.style)}|${run.cursor ? 1 : 0}|${run.text}`).join("\u0001");
      if (drawn[y] !== key) {
        drawn[y] = key;
        fillRow(row, runs);
      }
    });
    if (atEnd && scroller.scrollHeight !== undefined) {
      scroller.scrollTop = scroller.scrollHeight;
    }
  }
  let past: DomNode[] = [];

  // ------------------------------------------------------------ size

  function fit(): void {
    if (dead || ended || screen === null) {
      return;
    }
    const cell = probe.getBoundingClientRect?.();
    const width = grid.clientWidth ?? 0;
    const height = scroller.clientHeight ?? 0;
    if (cell === undefined || cell.width === 0 || cell.height === 0 || width === 0 || height === 0) {
      return;
    }
    const cols = Math.max(20, Math.min(400, Math.floor(width / (cell.width / 10))));
    const rows = Math.max(5, Math.min(200, Math.floor(height / cell.height)));
    const size = `${cols}x${rows}`;
    if (size === wantedSize) {
      return;
    }
    wantedSize = size;
    screen.resize(cols, rows);
    draw();
    io.resize(cols, rows).catch(() => {
      // The program may just have ended; the read loop reports that.
    });
  }

  const onSize = (): void => {
    if (sizeTimer !== undefined) clearTimeout(sizeTimer);
    sizeTimer = setTimeout(fit, 120);
  };
  const Observer = (globalThis as { ResizeObserver?: new (listener: () => void) => { observe(node: unknown): void; disconnect(): void } })
    .ResizeObserver;
  const observer = Observer === undefined ? undefined : new Observer(onSize);
  observer?.observe(scroller);

  // ------------------------------------------------------------ input

  function flush(): void {
    if (sending || queue === "" || dead || ended) {
      return;
    }
    const part = queue.slice(0, MAX_SEND);
    queue = queue.slice(part.length);
    sending = true;
    io.send(part)
      .catch((error: unknown) => {
        queue = "";
        if (!dead && !ended) note.textContent = t("term.sendFailed", { reason: reasonOf(error) });
      })
      .finally(() => {
        sending = false;
        flush();
      });
  }

  function send(data: string): void {
    if (data === "" || ended) {
      return;
    }
    queue += data;
    if (scroller.scrollHeight !== undefined) {
      scroller.scrollTop = scroller.scrollHeight;
    }
    flush();
  }

  const modes = () => screen ?? { applicationCursor: false, bracketedPaste: false };

  input.addEventListener("keydown", (event: DomEvent) => {
    if (event.isComposing === true) {
      return;
    }
    if (event.key === "F6") {
      event.preventDefault();
      after.focus();
      return;
    }
    const bytes = keyBytes(event, modes());
    if (bytes !== null) {
      event.preventDefault();
      send(bytes);
    }
  });
  const takeText = (event: DomEvent): void => {
    if (event.isComposing === true) {
      return;
    }
    const text = input.value;
    input.value = "";
    send(text.replace(/\r?\n/g, "\r"));
  };
  input.addEventListener("input", takeText);
  input.addEventListener("compositionend", () => takeText({ preventDefault: () => undefined }));
  input.addEventListener("paste", (event: DomEvent) => {
    event.preventDefault();
    send(pasteBytes(event.clipboardData?.getData("text/plain") ?? "", modes()));
  });
  box.addEventListener("mouseup", () => {
    const selection = (globalThis as { getSelection?: () => { readonly isCollapsed: boolean } | null }).getSelection?.();
    // A selection is for copying; a plain click is for typing.
    if (selection === undefined || selection === null || selection.isCollapsed) {
      input.focus();
    }
  });

  // ------------------------------------------------------------ output

  function end(code: number | null): void {
    ended = true;
    if (screen !== null) {
      screen.cursorVisible = false;
      draw();
    }
    box.setAttribute("data-ended", "true");
    note.textContent = code === null ? t("term.ended") : t("term.endedCode", { code });
    options.onExit?.(code);
  }

  async function poll(): Promise<void> {
    let chunk: TerminalChunk;
    try {
      chunk = await io.read(offset, WAIT_MS);
    } catch (error) {
      if (dead) {
        return;
      }
      failures += 1;
      note.textContent = t("term.readFailed", { reason: reasonOf(error) });
      if (failures < MAX_FAILURES) {
        timer = setTimeout(() => void poll(), RETRY_MS);
      }
      return;
    }
    if (dead) {
      return;
    }
    if (failures > 0) {
      failures = 0;
      note.textContent = "";
    }
    const first = screen === null;
    if (screen === null || chunk.truncated) {
      screen = new Screen(chunk.cols, chunk.rows);
      decoder = new TextDecoder("utf-8");
      seen = 0;
      past = [];
      drawn = [];
      history.replaceChildren();
      if (chunk.truncated) {
        note.textContent = t("action.truncated");
      }
    }
    const fresh = chunk.next_offset !== offset;
    offset = chunk.next_offset;
    if (chunk.data_base64 !== "") {
      screen.write(decoder.decode(Uint8Array.from(atob(chunk.data_base64), (ch) => ch.charCodeAt(0)), { stream: true }));
    }
    if (first || fresh) {
      draw();
    }
    if (!chunk.alive && !fresh) {
      end(chunk.exit_code);
      return;
    }
    if (first) {
      fit();
    }
    timer = setTimeout(() => void poll(), fresh ? 0 : IDLE_MS);
  }
  void poll();

  return {
    node,
    focus: () => input.focus(),
    destroy(): void {
      dead = true;
      if (timer !== undefined) clearTimeout(timer);
      if (sizeTimer !== undefined) clearTimeout(sizeTimer);
      observer?.disconnect();
    },
  };
}

function reasonOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
