/**
 * A terminal screen in memory (`MPW-WP25`): it turns the raw bytes of a PTY into a grid of
 * styled cells. It shows what the provider's own program draws and nothing else: no output is
 * interpreted as a chat, and nothing is ever answered on the owner's behalf.
 *
 * Covers what ConPTY and full-screen programs use (ECMA-48 / VT220 / xterm): cursor movement,
 * erase, insert and delete, scroll regions, the alternate screen, colours, wide characters and
 * line drawing. Unknown sequences are skipped.
 */

export interface Style {
  readonly fg: Ink;
  readonly bg: Ink;
  readonly bold: boolean;
  readonly dim: boolean;
  readonly italic: boolean;
  readonly underline: boolean;
  readonly strike: boolean;
  readonly inverse: boolean;
  readonly hidden: boolean;
}

/** Colours are named by meaning, because the page only has the colours of the design tokens. */
export type Ink = "default" | "quiet" | "danger" | "ok" | "warn" | "accent" | "strong";

export interface Cell {
  /** Empty for the second half of a wide character. */
  readonly ch: string;
  readonly style: Style;
}

export interface Run {
  readonly text: string;
  readonly style: Style;
  readonly cursor: boolean;
}

export const PLAIN: Style = {
  fg: "default", bg: "default", bold: false, dim: false, italic: false,
  underline: false, strike: false, inverse: false, hidden: false,
};

const MAX_SCROLLBACK = 2000;
const MAX_PARAMS = 32;
const MAX_STRING = 4096;

/** The 8 base colours: black, red, green, yellow, blue, magenta, cyan, white. */
const BASE: readonly Ink[] = ["quiet", "danger", "ok", "warn", "accent", "accent", "accent", "default"];

function inkOfRgb(r: number, g: number, b: number): Ink {
  const high = Math.max(r, g, b);
  const low = Math.min(r, g, b);
  if (high - low < 36) {
    return high > 200 || high < 56 ? "default" : "quiet";
  }
  if (r === high) {
    return g > b + 40 && g > r * 0.55 ? "warn" : "danger";
  }
  return g === high && g > b + 24 ? "ok" : "accent";
}

function inkOfIndex(index: number): Ink {
  if (index < 16) {
    return index === 8 ? "quiet" : BASE[index % 8] ?? "default";
  }
  if (index >= 232) {
    const level = 8 + (index - 232) * 10;
    return inkOfRgb(level, level, level);
  }
  const value = index - 16;
  const step = (n: number): number => (n === 0 ? 0 : 55 + n * 40);
  return inkOfRgb(step(Math.floor(value / 36)), step(Math.floor(value / 6) % 6), step(value % 6));
}

const WIDE: readonly (readonly [number, number])[] = [
  [0x1100, 0x115f], [0x231a, 0x231b], [0x2329, 0x232a], [0x23e9, 0x23ec], [0x25fd, 0x25fe], [0x2614, 0x2615],
  [0x2648, 0x2653], [0x26a1, 0x26a1], [0x26bd, 0x26be], [0x26d4, 0x26d4], [0x2705, 0x2705], [0x270a, 0x270b],
  [0x2728, 0x2728], [0x274c, 0x274c], [0x2753, 0x2755], [0x2757, 0x2757], [0x2795, 0x2797], [0x2b50, 0x2b50],
  [0x2e80, 0x303e], [0x3041, 0x33ff], [0x3400, 0x4dbf], [0x4e00, 0x9fff], [0xa000, 0xa4cf], [0xac00, 0xd7a3],
  [0xf900, 0xfaff], [0xfe30, 0xfe6f], [0xff00, 0xff60], [0xffe0, 0xffe6], [0x1f300, 0x1f64f],
  [0x1f680, 0x1f6ff], [0x1f7e0, 0x1f7eb], [0x1f900, 0x1f9ff], [0x1fa70, 0x1faff], [0x20000, 0x3fffd],
];

/** Columns a character takes: 0 (combining), 1 or 2. */
export function widthOf(ch: string): 0 | 1 | 2 {
  const code = ch.codePointAt(0) ?? 0;
  if (code < 0x300) {
    return 1;
  }
  if (code === 0x200d || (code >= 0xfe00 && code <= 0xfe0f) || /^\p{M}$/u.test(ch)) {
    return 0;
  }
  return WIDE.some(([from, to]) => code >= from && code <= to) ? 2 : 1;
}

const LINE_DRAWING: Readonly<Record<string, string>> = {
  j: "┘", k: "┐", l: "┌", m: "└", n: "┼", q: "─", t: "├", u: "┤", v: "┴", w: "┬", x: "│",
  a: "▒", "`": "◆", f: "°", g: "±", "~": "·", o: "⎺", s: "⎽", "0": "█",
};

interface Saved {
  readonly x: number;
  readonly y: number;
  readonly style: Style;
  readonly graphics: boolean;
}

type State = "ground" | "escape" | "csi" | "osc" | "string" | "charset";

export class Screen {
  cols: number;
  rows: number;
  x = 0;
  y = 0;
  cursorVisible = true;
  /** Arrow keys send `ESC O` instead of `ESC [`. */
  applicationCursor = false;
  bracketedPaste = false;
  /** Lines that scrolled off the top of the main screen, the oldest first. */
  readonly scrollback: Cell[][] = [];
  /** How many lines ever left the top, so a view knows how many are new to it. */
  scrolled = 0;

  private lines: Cell[][];
  private other: Cell[][] | null = null;
  private top = 0;
  private bottom: number;
  private style: Style = PLAIN;
  private wrapNext = false;
  private autowrap = true;
  private originMode = false;
  private insertMode = false;
  private graphics = false;
  private saved: Saved = { x: 0, y: 0, style: PLAIN, graphics: false };
  private savedMain: Saved | null = null;
  private last = " ";
  private state: State = "ground";
  private params = "";
  private stringLength = 0;
  private stringEscape = false;
  private charsetSlot = "(";

  constructor(cols: number, rows: number) {
    this.cols = cols;
    this.rows = rows;
    this.bottom = rows - 1;
    this.lines = this.blankScreen();
  }

  get alternate(): boolean {
    return this.other !== null;
  }

  private blank(): Cell {
    // Erased cells keep the current background, as terminals with "bce" do.
    return { ch: " ", style: this.style.bg === "default" ? PLAIN : { ...PLAIN, bg: this.style.bg } };
  }

  private blankLine(): Cell[] {
    const cell = this.blank();
    return Array.from({ length: this.cols }, () => cell);
  }

  private blankScreen(): Cell[][] {
    return Array.from({ length: this.rows }, () => this.blankLine());
  }

  private line(y: number): Cell[] {
    return this.lines[y] ?? [];
  }

  // ------------------------------------------------------------ reading

  /** One screen line as runs of equal style; the cursor is a run of its own. */
  runs(y: number): Run[] {
    return runsOf(this.line(y), this.cursorVisible && y === this.y ? Math.min(this.x, this.cols - 1) : -1);
  }

  text(): string {
    return this.lines.map((cells) => cells.map((cell) => cell.ch).join("").trimEnd()).join("\n").trimEnd();
  }

  // ------------------------------------------------------------ size

  resize(cols: number, rows: number): void {
    if (cols === this.cols && rows === this.rows) {
      return;
    }
    const fit = (lines: Cell[][], main: boolean): Cell[][] => {
      const wide = lines.map((line) =>
        line.length >= cols
          ? line.slice(0, cols)
          : [...line, ...Array.from({ length: cols - line.length }, () => ({ ch: " ", style: PLAIN }))]);
      while (wide.length > rows) {
        // Give up empty space under the cursor first, then the oldest lines.
        if (wide.length - 1 > this.y && (wide.at(-1) ?? []).every((cell) => cell.ch === " ")) {
          wide.pop();
        } else {
          const gone = wide.shift();
          if (main && gone !== undefined) {
            this.remember(gone);
          }
          this.y = Math.max(0, this.y - 1);
        }
      }
      while (wide.length < rows) {
        wide.push(Array.from({ length: cols }, () => ({ ch: " ", style: PLAIN })));
      }
      return wide;
    };
    this.cols = cols;
    this.rows = rows;
    const y = this.y;
    if (this.other !== null) {
      this.other = fit(this.other, true);
      this.y = y;
    }
    this.lines = fit(this.lines, !this.alternate);
    this.top = 0;
    this.bottom = rows - 1;
    this.x = Math.min(this.x, cols - 1);
    this.y = Math.min(this.y, rows - 1);
    this.wrapNext = false;
  }

  private remember(line: Cell[]): void {
    this.scrollback.push(line);
    this.scrolled += 1;
    if (this.scrollback.length > MAX_SCROLLBACK) {
      this.scrollback.shift();
    }
  }

  // ------------------------------------------------------------ writing

  write(text: string): void {
    for (const ch of text) {
      this.feed(ch);
    }
  }

  private feed(ch: string): void {
    switch (this.state) {
      case "ground":
        this.ground(ch);
        return;
      case "escape":
        this.escape(ch);
        return;
      case "charset":
        if (this.charsetSlot === "(") {
          this.graphics = ch === "0";
        }
        this.state = "ground";
        return;
      case "csi":
        this.csi(ch);
        return;
      default:
        this.string(ch);
    }
  }

  private ground(ch: string): void {
    switch (ch) {
      case "\x1b":
        this.state = "escape";
        return;
      case "\r":
        this.x = 0;
        this.wrapNext = false;
        return;
      case "\n":
      case "\x0b":
      case "\x0c":
        this.index();
        return;
      case "\b":
        this.x = Math.max(0, this.x - 1);
        this.wrapNext = false;
        return;
      case "\t":
        this.x = Math.min(this.cols - 1, (Math.floor(this.x / 8) + 1) * 8);
        return;
      default:
        if (ch < " " || ch === "\x7f") {
          return;
        }
        this.put(this.graphics ? LINE_DRAWING[ch] ?? ch : ch);
    }
  }

  private put(ch: string): void {
    const width = widthOf(ch);
    if (width === 0) {
      const at = this.wrapNext ? this.x : this.x - 1;
      const line = this.line(this.y);
      const base = line[at]?.ch === "" ? at - 1 : at;
      const cell = line[base];
      // Bounded, so a stream of marks cannot grow one cell without end.
      if (cell !== undefined && cell.ch.length < 16) {
        line[base] = { ...cell, ch: cell.ch + ch };
      }
      return;
    }
    if (this.wrapNext && this.autowrap) {
      this.x = 0;
      this.index();
    }
    if (width === 2 && this.x === this.cols - 1) {
      if (!this.autowrap) {
        return;
      }
      this.x = 0;
      this.index();
    }
    this.wrapNext = false;
    const line = this.line(this.y);
    if (this.insertMode) {
      this.insertCells(width);
    }
    this.split(line, this.x);
    this.split(line, this.x + width);
    line[this.x] = { ch, style: this.style };
    if (width === 2 && this.x + 1 < this.cols) {
      line[this.x + 1] = { ch: "", style: this.style };
    }
    this.last = ch;
    this.x += width;
    if (this.x >= this.cols) {
      this.x = this.cols - 1;
      this.wrapNext = true;
    }
  }

  /** A wide character cut in half at `x` leaves a blank, not half a character. */
  private split(line: Cell[], x: number): void {
    const cell = line[x];
    if (cell?.ch === "" && x > 0) {
      line[x - 1] = { ch: " ", style: cell.style };
      line[x] = { ch: " ", style: cell.style };
    }
  }

  private index(): void {
    this.wrapNext = false;
    if (this.y === this.bottom) {
      this.scrollUp(1);
    } else if (this.y < this.rows - 1) {
      this.y += 1;
    }
  }

  private reverseIndex(): void {
    this.wrapNext = false;
    if (this.y === this.top) {
      this.scrollDown(1);
    } else if (this.y > 0) {
      this.y -= 1;
    }
  }

  private scrollUp(count: number, from = this.top): void {
    for (let n = Math.min(count, this.bottom - from + 1); n > 0; n -= 1) {
      const [gone] = this.lines.splice(from, 1);
      this.lines.splice(this.bottom, 0, this.blankLine());
      if (from === 0 && gone !== undefined && !this.alternate) {
        this.remember(gone);
      }
    }
  }

  private scrollDown(count: number, from = this.top): void {
    for (let n = Math.min(count, this.bottom - from + 1); n > 0; n -= 1) {
      this.lines.splice(this.bottom, 1);
      this.lines.splice(from, 0, this.blankLine());
    }
  }

  private insertCells(count: number): void {
    const line = this.line(this.y);
    const n = Math.min(count, this.cols - this.x);
    this.split(line, this.x);
    line.splice(this.x, 0, ...Array.from({ length: n }, () => this.blank()));
    line.length = this.cols;
  }

  // ------------------------------------------------------------ escape sequences

  private escape(ch: string): void {
    this.state = "ground";
    switch (ch) {
      case "[":
        this.state = "csi";
        this.params = "";
        return;
      case "]":
        this.state = "osc";
        this.stringLength = 0;
        this.stringEscape = false;
        return;
      case "P":
      case "X":
      case "^":
      case "_":
        this.state = "string";
        this.stringLength = 0;
        this.stringEscape = false;
        return;
      case "(":
      case ")":
      case "*":
      case "+":
      case "#":
      case "%":
      case " ":
        this.state = "charset";
        this.charsetSlot = ch;
        return;
      case "7":
        this.saveCursor();
        return;
      case "8":
        this.restoreCursor(this.saved);
        return;
      case "D":
        this.index();
        return;
      case "E":
        this.x = 0;
        this.index();
        return;
      case "M":
        this.reverseIndex();
        return;
      case "c":
        this.reset();
        return;
      case "\x1b":
        this.state = "escape";
        return;
      default:
    }
  }

  /** Window titles, links, clipboard requests and device strings: read to their end and dropped. */
  private string(ch: string): void {
    this.stringLength += 1;
    if (this.stringEscape) {
      this.stringEscape = false;
      if (ch === "\\") {
        this.state = "ground";
      } else {
        this.state = "escape";
        this.escape(ch);
      }
      return;
    }
    if (ch === "\x1b") {
      this.stringEscape = true;
    } else if ((ch === "\x07" && this.state === "osc") || ch === "\x18" || ch === "\x9c" || this.stringLength > MAX_STRING) {
      this.state = "ground";
    }
  }

  private csi(ch: string): void {
    if (ch === "\x1b") {
      this.state = "escape";
      return;
    }
    if (ch < " ") {
      this.ground(ch);
      return;
    }
    if (ch >= "@" && ch <= "~") {
      this.state = "ground";
      this.control(ch, this.params);
      return;
    }
    this.params += ch;
    if (this.params.length > 256) {
      this.state = "ground";
    }
  }

  private control(final: string, raw: string): void {
    const marker = /^[?<=>]/.exec(raw)?.[0] ?? "";
    const middle = /[ -/]$/.exec(raw)?.[0] ?? "";
    const numbers = raw.replace(/^[?<=>]/, "").replace(/[ -/]+$/, "").split(";").slice(0, MAX_PARAMS);
    const at = (index: number, fallback: number): number => {
      const value = Number.parseInt(numbers[index] ?? "", 10);
      return Number.isNaN(value) || value === 0 ? fallback : Math.min(value, 9999);
    };
    if (marker === "?" && (final === "h" || final === "l")) {
      for (const number of numbers) {
        this.privateMode(Number.parseInt(number, 10), final === "h");
      }
      return;
    }
    if (marker !== "" || (middle !== "" && !(middle === "!" && final === "p"))) {
      return;
    }
    const n = at(0, 1);
    switch (final) {
      case "A":
        this.moveTo(this.x, Math.max(this.y >= this.top ? this.top : 0, this.y - n));
        return;
      case "B":
      case "e":
        this.moveTo(this.x, Math.min(this.y <= this.bottom ? this.bottom : this.rows - 1, this.y + n));
        return;
      case "C":
      case "a":
        this.moveTo(this.x + n, this.y);
        return;
      case "D":
        this.moveTo(this.x - n, this.y);
        return;
      case "E":
        this.moveTo(0, this.y + n);
        return;
      case "F":
        this.moveTo(0, this.y - n);
        return;
      case "G":
      case "`":
        this.moveTo(n - 1, this.y);
        return;
      case "d":
        this.moveTo(this.x, n - 1 + (this.originMode ? this.top : 0));
        return;
      case "H":
      case "f":
        this.moveTo(at(1, 1) - 1, n - 1 + (this.originMode ? this.top : 0));
        return;
      case "J":
        this.eraseScreen(at(0, 0));
        return;
      case "K":
        this.eraseLine(at(0, 0));
        return;
      case "X":
        this.erase(this.y, this.x, this.x + n);
        return;
      case "@":
        this.insertCells(n);
        return;
      case "P": {
        const line = this.line(this.y);
        this.split(line, this.x);
        line.splice(this.x, Math.min(n, this.cols - this.x));
        while (line.length < this.cols) {
          line.push(this.blank());
        }
        return;
      }
      case "L":
        if (this.y >= this.top && this.y <= this.bottom) {
          this.scrollDown(n, this.y);
        }
        return;
      case "M":
        if (this.y >= this.top && this.y <= this.bottom) {
          for (let left = Math.min(n, this.bottom - this.y + 1); left > 0; left -= 1) {
            this.lines.splice(this.y, 1);
            this.lines.splice(this.bottom, 0, this.blankLine());
          }
        }
        return;
      case "S":
        this.scrollUp(n);
        return;
      case "T":
        this.scrollDown(n);
        return;
      case "b":
        for (let left = Math.min(n, this.cols * this.rows); left > 0; left -= 1) {
          this.put(this.last);
        }
        return;
      case "Z":
        this.x = Math.max(0, (Math.ceil(this.x / 8) - n) * 8);
        return;
      case "m":
        this.sgr(numbers);
        return;
      case "r": {
        const from = n - 1;
        const to = Math.min(at(1, this.rows), this.rows) - 1;
        if (from < to) {
          this.top = from;
          this.bottom = to;
          this.moveTo(0, this.originMode ? from : 0);
        }
        return;
      }
      case "s":
        this.saveCursor();
        return;
      case "u":
        this.restoreCursor(this.saved);
        return;
      case "h":
      case "l":
        if (numbers.includes("4")) {
          this.insertMode = final === "h";
        }
        return;
      case "p":
        if (middle === "!") {
          this.softReset();
        }
        return;
      default:
    }
  }

  private privateMode(mode: number, on: boolean): void {
    switch (mode) {
      case 1:
        this.applicationCursor = on;
        return;
      case 6:
        this.originMode = on;
        this.moveTo(0, on ? this.top : 0);
        return;
      case 7:
        this.autowrap = on;
        return;
      case 25:
        this.cursorVisible = on;
        return;
      case 47:
      case 1047:
      case 1049:
        this.alternateScreen(on, mode === 1049);
        return;
      case 2004:
        this.bracketedPaste = on;
        return;
      default:
    }
  }

  private alternateScreen(on: boolean, withCursor: boolean): void {
    if (on === this.alternate) {
      return;
    }
    if (on) {
      if (withCursor) {
        this.savedMain = { x: this.x, y: this.y, style: this.style, graphics: this.graphics };
      }
      this.other = this.lines;
      this.lines = this.blankScreen();
    } else {
      this.lines = this.other ?? this.blankScreen();
      this.other = null;
      if (withCursor && this.savedMain !== null) {
        this.restoreCursor(this.savedMain);
      }
      this.savedMain = null;
    }
    this.top = 0;
    this.bottom = this.rows - 1;
  }

  private moveTo(x: number, y: number): void {
    const low = this.originMode ? this.top : 0;
    const high = this.originMode ? this.bottom : this.rows - 1;
    this.x = Math.max(0, Math.min(this.cols - 1, x));
    this.y = Math.max(low, Math.min(high, y));
    this.wrapNext = false;
  }

  private erase(y: number, from: number, to: number): void {
    const line = this.line(y);
    const end = Math.min(to, this.cols);
    this.split(line, from);
    this.split(line, end);
    for (let x = Math.max(0, from); x < end; x += 1) {
      line[x] = this.blank();
    }
    this.wrapNext = false;
  }

  private eraseLine(how: number): void {
    this.erase(this.y, how === 0 ? this.x : 0, how === 1 ? this.x + 1 : this.cols);
  }

  private eraseScreen(how: number): void {
    if (how === 3) {
      this.scrollback.length = 0;
      return;
    }
    if (how === 0 || how === 1) {
      this.eraseLine(how);
    }
    const from = how === 0 ? this.y + 1 : 0;
    const to = how === 1 ? this.y : this.rows;
    for (let y = from; y < to; y += 1) {
      this.lines[y] = this.blankLine();
    }
  }

  private saveCursor(): void {
    this.saved = { x: this.x, y: this.y, style: this.style, graphics: this.graphics };
  }

  private restoreCursor(saved: Saved): void {
    this.x = Math.min(saved.x, this.cols - 1);
    this.y = Math.min(saved.y, this.rows - 1);
    this.style = saved.style;
    this.graphics = saved.graphics;
    this.wrapNext = false;
  }

  private softReset(): void {
    this.style = PLAIN;
    this.top = 0;
    this.bottom = this.rows - 1;
    this.originMode = false;
    this.insertMode = false;
    this.autowrap = true;
    this.cursorVisible = true;
    this.applicationCursor = false;
    this.graphics = false;
  }

  private reset(): void {
    this.softReset();
    this.other = null;
    this.savedMain = null;
    this.bracketedPaste = false;
    this.lines = this.blankScreen();
    this.x = 0;
    this.y = 0;
    this.wrapNext = false;
    this.saveCursor();
  }

  private sgr(parts: readonly string[]): void {
    // `38:2::r:g:b` is the same as `38;2;r;g;b`; an underline style such as `4:3` is one value.
    const codes: number[] = [];
    for (const part of parts) {
      const subs = part.split(":");
      const head = Number.parseInt(subs[0] ?? "", 10);
      if (subs.length > 1 && (head === 38 || head === 48 || head === 58)) {
        const rest = subs.slice(1).map((value) => Number.parseInt(value, 10));
        codes.push(head, rest[0] ?? 0, ...(rest[0] === 2 ? rest.slice(-3) : rest.slice(1)).map((value) => value || 0));
      } else if (subs.length > 1 && head === 4) {
        codes.push(subs[1] === "0" ? 24 : 4);
      } else {
        codes.push(Number.isNaN(head) ? 0 : head);
      }
    }
    for (let index = 0; index < codes.length; index += 1) {
      const code = codes[index] ?? 0;
      if (code === 38 || code === 48 || code === 58) {
        const kind = codes[index + 1];
        let ink: Ink = "default";
        if (kind === 5) {
          ink = inkOfIndex(codes[index + 2] ?? 0);
          index += 2;
        } else if (kind === 2) {
          ink = inkOfRgb(codes[index + 2] ?? 0, codes[index + 3] ?? 0, codes[index + 4] ?? 0);
          index += 4;
        }
        if (code !== 58) {
          this.style = { ...this.style, [code === 38 ? "fg" : "bg"]: code === 48 && ink === "default" ? "quiet" : ink };
        }
        continue;
      }
      this.style = styled(this.style, code);
    }
  }
}

function styled(style: Style, code: number): Style {
  switch (code) {
    case 0:
      return PLAIN;
    case 1:
      return { ...style, bold: true };
    case 2:
      return { ...style, dim: true };
    case 3:
      return { ...style, italic: true };
    case 4:
    case 21:
      return { ...style, underline: true };
    case 7:
      return { ...style, inverse: true };
    case 8:
      return { ...style, hidden: true };
    case 9:
      return { ...style, strike: true };
    case 22:
      return { ...style, bold: false, dim: false };
    case 23:
      return { ...style, italic: false };
    case 24:
      return { ...style, underline: false };
    case 27:
      return { ...style, inverse: false };
    case 28:
      return { ...style, hidden: false };
    case 29:
      return { ...style, strike: false };
    case 39:
      return { ...style, fg: "default" };
    case 49:
      return { ...style, bg: "default" };
    default:
  }
  if (code >= 30 && code <= 37) {
    return { ...style, fg: BASE[code - 30] ?? "default" };
  }
  if (code >= 90 && code <= 97) {
    return { ...style, fg: code === 97 ? "strong" : BASE[code - 90] ?? "default" };
  }
  if ((code >= 40 && code <= 47) || (code >= 100 && code <= 107)) {
    const ink = BASE[code % 10] ?? "default";
    return { ...style, bg: ink === "default" ? "strong" : ink };
  }
  return style;
}

export function runsOf(line: readonly Cell[], cursor = -1): Run[] {
  const runs: Run[] = [];
  let text = "";
  let style: Style = PLAIN;
  const push = (): void => {
    if (text !== "") {
      runs.push({ text, style, cursor: false });
    }
    text = "";
  };
  // The cursor on the second half of a wide character is drawn on the character.
  const at = cursor > 0 && line[cursor]?.ch === "" ? cursor - 1 : cursor;
  line.forEach((cell, x) => {
    if (x === at) {
      push();
      runs.push({ text: cell.ch === "" ? " " : cell.ch, style: cell.style, cursor: true });
      return;
    }
    if (cell.style !== style && !sameStyle(cell.style, style)) {
      push();
    }
    style = cell.style;
    text += cell.ch;
  });
  push();
  // Blank space at the end of a line carries nothing.
  const tail = runs.at(-1);
  if (tail !== undefined && !tail.cursor && sameStyle(tail.style, PLAIN)) {
    const trimmed = tail.text.trimEnd();
    runs.pop();
    if (trimmed !== "") {
      runs.push({ ...tail, text: trimmed });
    }
  }
  return runs;
}

function sameStyle(a: Style, b: Style): boolean {
  return a === b || (a.fg === b.fg && a.bg === b.bg && a.bold === b.bold && a.dim === b.dim && a.italic === b.italic
    && a.underline === b.underline && a.strike === b.strike && a.inverse === b.inverse && a.hidden === b.hidden);
}
