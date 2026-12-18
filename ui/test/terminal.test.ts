import assert from "node:assert/strict";
import test from "node:test";
import type { DomEvent } from "../src/dom.ts";
import { createTranslator } from "../src/i18n.ts";
import { makeDom } from "../src/dom.ts";
import type { Env } from "../src/screens/common.ts";
import { keyBytes, pasteBytes } from "../src/terminal/keys.ts";
import { terminalView } from "../src/terminal/view.ts";
import { Screen } from "../src/terminal/vt.ts";
import type { TerminalChunk } from "../src/workspace-types.ts";
import { createHost, FakeNode, settle } from "./fake-dom.ts";

function screen(text: string, cols = 20, rows = 5): Screen {
  const made = new Screen(cols, rows);
  made.write(text);
  return made;
}

// ------------------------------------------------------------ the screen

test("text, line ends, backspace, tabs and wrapping land where a terminal puts them", () => {
  assert.equal(screen("one\r\ntwo\b!\tx").text(), "one\ntw!     x");
  assert.equal(screen("abcdefgh", 5).text(), "abcde\nfgh");
  // The last column waits: a carriage return after it does not skip a line.
  assert.equal(screen("abcde\r\nfg", 5).text(), "abcde\nfg");
  assert.equal(screen("\x1b[?7labcdefgh", 5).text(), "abcdh");
});

test("the cursor moves, and erase and insert act on the right cells", () => {
  assert.equal(screen("\x1b[2;3Hx\x1b[1;1Hy\x1b[4Gz").text(), "y  z\n  x");
  assert.equal(screen("abcdef\x1b[1;3H\x1b[K").text(), "ab");
  assert.equal(screen("abcdef\x1b[1;3H\x1b[1K").text(), "   def");
  assert.equal(screen("abcdef\x1b[1;2H\x1b[2P").text(), "adef");
  assert.equal(screen("abcdef\x1b[1;2H\x1b[2@").text(), "a  bcdef");
  assert.equal(screen("abcdef\x1b[1;2H\x1b[3X").text(), "a   ef");
  assert.equal(screen("a\r\nb\r\nc\x1b[2;1H\x1b[J").text(), "a");
  assert.equal(screen("a\r\nb\r\nc\x1b[2J").text(), "");
  assert.equal(screen("-\x1b[4b").text(), "-----");
});

test("a scroll region scrolls alone, and lines that leave the top of the screen are kept", () => {
  const region = screen("1\r\n2\r\n3\r\n4\r\n5\x1b[2;4r\x1b[4;1H\n", 10, 5);
  assert.equal(region.text(), "1\n3\n4\n\n5");
  assert.equal(region.scrollback.length, 0);
  assert.equal(screen("1\r\n2\r\n3\x1b[2;1H\x1b[L", 10, 5).text(), "1\n\n2\n3");
  assert.equal(screen("1\r\n2\r\n3\x1b[1;1H\x1b[M", 10, 5).text(), "2\n3");
  assert.equal(screen("1\r\n2\x1b[1;1H\x1bM", 10, 5).text(), "\n1\n2");
  const long = screen("1\r\n2\r\n3\r\n4", 10, 3);
  assert.equal(long.text(), "2\n3\n4");
  assert.equal(long.scrolled, 1);
  assert.equal(long.scrollback[0]?.map((cell) => cell.ch).join("").trim(), "1");
});

test("the alternate screen leaves the main screen as it was", () => {
  const made = screen("shell$\x1b[?1049h\x1b[2J\x1b[Hfull screen");
  assert.equal(made.alternate, true);
  assert.equal(made.text(), "full screen");
  made.write("\x1b[?1049l!");
  assert.equal(made.text(), "shell$!");
});

test("colours and weight become named styles, whatever way they are written", () => {
  const fg = (text: string) => screen(`${text}x`).runs(0)[0]?.style.fg;
  assert.equal(fg("\x1b[31m"), "danger");
  assert.equal(fg("\x1b[92m"), "ok");
  assert.equal(fg("\x1b[38;5;196m"), "danger");
  assert.equal(fg("\x1b[38;2;215;119;87m"), "danger");
  assert.equal(fg("\x1b[38:2::0:200:80m"), "ok");
  assert.equal(fg("\x1b[31m\x1b[0m"), "default");
  const runs = screen("a\x1b[1;7mb\x1b[22;27mc\x1b[?25l").runs(0);
  assert.deepEqual(runs.map((run) => [run.text, run.style.bold, run.style.inverse]), [["a", false, false], ["b", true, true], ["c", false, false]]);
});

test("wide characters take two columns, marks join the character before them, line drawing is drawn", () => {
  const wide = screen("日本x");
  assert.equal(wide.x, 5);
  assert.equal(wide.text(), "日本x");
  assert.equal(screen("日\x1b[1;2Hx").text(), " x");
  assert.equal(screen("e\u0301x").x, 2);
  assert.equal(screen("\x1b(0lqk\x1b(B-").text(), "┌─┐-");
});

test("titles, links, clipboard writes and unknown sequences leave no text behind", () => {
  assert.equal(screen("\x1b]0;a title\x07ok").text(), "ok");
  assert.equal(screen("\x1b]8;;file:///x\x1b\\link\x1b]8;;\x1b\\").text(), "link");
  assert.equal(screen("\x1b]52;c;c2VjcmV0\x07\x1bP+q\x1b\\\x1b[>4;2m\x1b[?9001h\x1b[6n\x1b[cend").text(), "end");
});

test("resizing keeps the text around the cursor", () => {
  const made = screen("1\r\n2\r\n3\r\n4", 10, 5);
  made.resize(8, 3);
  assert.equal(made.text(), "2\n3\n4");
  assert.equal(made.y, 2);
  made.resize(12, 6);
  made.write("!");
  assert.equal(made.text(), "2\n3\n4!");
});

test("any bytes at all are survived", () => {
  let seed = 7;
  const made = new Screen(30, 8);
  const alphabet = "\x1b[]0123456789;?:hlHJKmrLMPX@STabcde\r\n\b\t\x07日é ";
  for (let step = 0; step < 20_000; step += 1) {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    made.write([...alphabet][seed % [...alphabet].length] ?? "");
    if (step % 1000 === 0) made.resize(20 + (seed % 60), 5 + (seed % 20));
  }
  for (let y = 0; y < made.rows; y += 1) made.runs(y);
  assert.ok(made.x < made.cols && made.y < made.rows);
});

// ------------------------------------------------------------ keys

const modes = { applicationCursor: false, bracketedPaste: false };
const key = (name: string, extra: Partial<DomEvent> = {}): string | null =>
  keyBytes({ key: name, preventDefault: () => undefined, ...extra }, modes);

test("keys send what xterm sends, and text and clipboard shortcuts stay with the page", () => {
  assert.equal(key("Enter"), "\r");
  assert.equal(key("Enter", { shiftKey: true }), "\x1b\r");
  assert.equal(key("Escape"), "\x1b");
  assert.equal(key("Tab"), "\t");
  assert.equal(key("Tab", { shiftKey: true }), "\x1b[Z");
  assert.equal(key("Backspace"), "\x7f");
  assert.equal(key("ArrowUp"), "\x1b[A");
  assert.equal(keyBytes({ key: "ArrowUp", preventDefault: () => undefined }, { ...modes, applicationCursor: true }), "\x1bOA");
  assert.equal(key("ArrowLeft", { ctrlKey: true }), "\x1b[1;5D");
  assert.equal(key("PageDown"), "\x1b[6~");
  assert.equal(key("c", { ctrlKey: true }), "\x03");
  assert.equal(key("b", { altKey: true }), "\x1bb");
  for (const left of [key("a"), key("é"), key("v", { ctrlKey: true }), key("C", { ctrlKey: true, shiftKey: true }), key("@", { ctrlKey: true, altKey: true }), key("Shift")]) {
    assert.equal(left, null);
  }
});

test("a paste cannot end its own brackets or send control codes", () => {
  assert.equal(pasteBytes("a\r\nb\n", modes), "a\rb\r");
  assert.equal(pasteBytes("x\x1b[201~y", { ...modes, bracketedPaste: true }), "\x1b[200~x[201~y\x1b[201~");
});

// ------------------------------------------------------------ the view

function env(): { env: Env; root: FakeNode } {
  const host = createHost();
  const none = (): void => undefined;
  const made = {
    dom: makeDom(host.doc),
    i18n: createTranslator("id"),
    now: 0,
    nav: { openProject: none, openTask: none, openRules: none, openSession: none, openInit: none, newSession: none, openTab: none, back: none },
    projectName: (id: string) => id,
    active: () => host.doc.activeElement,
    drawn: none,
  } satisfies Env;
  return { env: made, root: host.root };
}

const b64 = (bytes: Uint8Array): string => Buffer.from(bytes).toString("base64");

test("the view draws output split inside a character, sends keys in order, and reports the end", async () => {
  const bytes = Buffer.from("halo é \x1b[31mmerah\x1b[0m", "utf8");
  const cut = bytes.indexOf(0xc3) + 1;
  const parts = [bytes.subarray(0, cut), bytes.subarray(cut)];
  const sent: string[] = [];
  let alive = true;
  let ended: number | null | undefined;
  let offset = 0;
  const made = env();
  const view = terminalView(made.env, {
    read: async (from): Promise<TerminalChunk> => {
      const part = from === offset ? parts.shift() : undefined;
      offset += part?.length ?? 0;
      return {
        data_base64: part === undefined ? "" : b64(part), next_offset: offset, truncated: false,
        alive: alive || part !== undefined, cols: 40, rows: 6, exit_code: alive ? null : 3,
      };
    },
    send: async (data) => void sent.push(data),
    resize: async () => undefined,
  }, { label: "Terminal uji", onExit: (code) => (ended = code) });
  made.root.append(view.node);
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.match(made.root.text(), /halo é merah/);
  assert.equal(made.root.byClass("mpw-ink-danger")[0]?.text(), "merah");
  assert.deepEqual(sent, [], "nothing is answered on the owner's behalf");

  const input = made.root.byAttr("data-terminal-input", "true")[0]! as FakeNode & { value: string };
  assert.equal(input.attributes["aria-label"], "Terminal uji");
  input.value = "ya";
  input.dispatch("input");
  input.key("Enter");
  input.dispatch("paste", { clipboardData: { getData: () => "a\nb" } });
  await settle();
  assert.equal(sent.join(""), "ya\ra\rb");
  assert.equal(input.value, "");

  assert.equal(input.key("F6"), true);
  alive = false;
  await new Promise((resolve) => setTimeout(resolve, 80));
  assert.equal(ended, 3);
  assert.match(made.root.text(), /Program sudah selesai \(kode 3\)/);
  assert.match(made.root.text(), /halo é merah/, "what was shown stays readable");
  view.destroy();
});

test("a terminal that cannot be read says why and stops asking after a while", async () => {
  let asked = 0;
  const made = env();
  const view = terminalView(made.env, {
    read: async () => {
      asked += 1;
      throw new Error("no terminal");
    },
    send: async () => undefined,
    resize: async () => undefined,
  }, { label: "x" });
  made.root.append(view.node);
  await settle();
  assert.match(made.root.text(), /Terminal tidak bisa dibaca: no terminal/);
  view.destroy();
  assert.equal(asked, 1);
});
