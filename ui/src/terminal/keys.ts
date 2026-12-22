import type { DomEvent } from "../dom.ts";

/** The modes of the running program that change what a key or a paste sends. */
export interface KeyModes {
  readonly applicationCursor: boolean;
  readonly bracketedPaste: boolean;
}

const CURSOR: Readonly<Record<string, string>> = {
  ArrowUp: "A", ArrowDown: "B", ArrowRight: "C", ArrowLeft: "D", Home: "H", End: "F",
};
const TILDE: Readonly<Record<string, number>> = {
  Insert: 2, Delete: 3, PageUp: 5, PageDown: 6, F5: 15, F7: 18, F8: 19, F9: 20, F10: 21, F11: 23, F12: 24,
};
const FUNCTION: Readonly<Record<string, string>> = { F1: "P", F2: "Q", F3: "R", F4: "S" };
const CONTROL: Readonly<Record<string, string>> = {
  " ": "\x00", "@": "\x00", "[": "\x1b", "\\": "\x1c", "]": "\x1d", "^": "\x1e", _: "\x1f", "/": "\x1f", "?": "\x7f",
};

/**
 * What a key press sends to the program, as xterm does it; `null` leaves the key to the page:
 * printable text (it arrives as text, so dead keys and input methods work) and the shortcuts
 * for copy and paste.
 */
export function keyBytes(event: DomEvent, modes: KeyModes): string | null {
  const key = event.key ?? "";
  const alt = event.altKey === true;
  const ctrl = event.ctrlKey === true;
  const shift = event.shiftKey === true;
  if (event.metaKey === true) {
    return null;
  }
  const modifier = 1 + (shift ? 1 : 0) + (alt ? 2 : 0) + (ctrl ? 4 : 0);
  const cursor = CURSOR[key];
  if (cursor !== undefined) {
    if (modifier > 1) {
      return `\x1b[1;${modifier}${cursor}`;
    }
    return modes.applicationCursor ? `\x1bO${cursor}` : `\x1b[${cursor}`;
  }
  const tilde = TILDE[key];
  if (tilde !== undefined) {
    return modifier > 1 ? `\x1b[${tilde};${modifier}~` : `\x1b[${tilde}~`;
  }
  const fn = FUNCTION[key];
  if (fn !== undefined) {
    return modifier > 1 ? `\x1b[1;${modifier}${fn}` : `\x1bO${fn}`;
  }
  const escape = alt ? "\x1b" : "";
  switch (key) {
    case "Enter":
      // Shift+Enter adds a line in the providers' editors; they read it as Alt+Enter.
      return shift || alt ? "\x1b\r" : "\r";
    case "Backspace":
      return `${escape}${ctrl ? "\x08" : "\x7f"}`;
    case "Tab":
      return shift ? "\x1b[Z" : ctrl ? null : "\t";
    case "Escape":
      return "\x1b";
    default:
  }
  // AltGr arrives as Ctrl+Alt with the final character: that is text, not a shortcut.
  if ([...key].length !== 1 || (ctrl && alt)) {
    return null;
  }
  if (ctrl) {
    const lower = key.toLowerCase();
    if (shift || lower === "v") {
      return null;
    }
    if (lower >= "a" && lower <= "z") {
      return String.fromCharCode(lower.charCodeAt(0) - 96);
    }
    return CONTROL[key] ?? null;
  }
  return alt ? `\x1b${key}` : null;
}

/** Pasted text: line ends as Enter, and no escape sequence of its own. */
export function pasteBytes(text: string, modes: KeyModes): string {
  const clean = text.replace(/\r?\n/g, "\r").replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\x9b]/g, "");
  return modes.bracketedPaste ? `\x1b[200~${clean}\x1b[201~` : clean;
}
