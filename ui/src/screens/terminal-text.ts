type State = "text" | "escape" | "intermediate" | "csi" | "osc" | "string";

// A malformed unterminated control string must not swallow the rest of the log.
const MAX_CONTROL_LENGTH = 2048;
const ESC = "\x1b";

/** Incremental plain-text projection of terminal output. It does not execute terminal controls. */
export function terminalText() {
  let state: State = "text";
  let length = 0;
  let stringEscape = false;

  function begin(next: State): void {
    state = next;
    length = 0;
    stringEscape = false;
  }

  return {
    reset: () => begin("text"),
    read(text: string, final = false): string {
      let output = "";
      for (const character of text) {
        const byte = character.charCodeAt(0);
        if (state !== "text" && ++length > MAX_CONTROL_LENGTH) begin("text");

        if (state === "osc" || state === "string") {
          if ((stringEscape && character === "\\") || byte === 0x9c || (state === "osc" && byte === 7)) {
            begin("text");
          } else {
            stringEscape = character === ESC;
          }
          continue;
        }

        if (character === ESC) {
          begin("escape");
          continue;
        }
        if (state === "escape") {
          const next = character === "[" ? "csi" : character === "]" ? "osc" : "PX^_".includes(character) ? "string"
            : byte >= 0x20 && byte <= 0x2f ? "intermediate" : null;
          if (next !== null) {
            begin(next);
            continue;
          }
          begin("text");
          // ESC sequences without an intermediate accept finals 0x30–0x7e.
          if (byte >= 0x30 && byte <= 0x7e) continue;
        } else if (state === "intermediate") {
          if (byte >= 0x20 && byte <= 0x2f) continue;
          begin("text");
          if (byte >= 0x30 && byte <= 0x7e) continue;
        } else if (state === "csi") {
          if (byte >= 0x20 && byte <= 0x3f) continue;
          begin("text");
          if (byte >= 0x40 && byte <= 0x7e) continue;
        }

        switch (byte) {
          case 0x9b: begin("csi"); break;
          case 0x9d: begin("osc"); break;
          case 0x90: case 0x98: case 0x9e: case 0x9f: begin("string"); break;
          default:
            if (character === "\n" || character === "\t" || byte >= 0x20 && (byte < 0x7f || byte > 0x9f)) output += character;
        }
      }
      if (final) begin("text");
      return output;
    },
  };
}
