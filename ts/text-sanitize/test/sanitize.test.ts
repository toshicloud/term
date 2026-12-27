import { describe, expect, it } from "vitest";

import * as api from "../src/index.js";
import { createTerminalSanitizer, sanitizeTerminalOutput, sanitizeText } from "../src/index.js";

describe("public API surface", () => {
  it("exports only the domain-neutral sanitizer functions", () => {
    expect(Object.keys(api).sort()).toEqual([
      "createTerminalSanitizer",
      "sanitizeExternalUrl",
      "sanitizeHttpsUrl",
      "sanitizeTerminalOutput",
      "sanitizeText",
    ]);
  });

  it("sanitizeTerminalOutput matches sanitizeText", () => {
    for (const input of ["", "plain", "\x1b[31mred\x1b[0m", "a\nb\tc\rd", "\u202e\u200b\u{e0041}"]) {
      expect(sanitizeTerminalOutput(input)).toBe(sanitizeText(input));
    }
  });
});

describe("streaming terminal sanitizer", () => {
  it("strips escapes and invisible characters", () => {
    expect(sanitizeText("")).toBe("");
    expect(sanitizeText("plain text, ✓ 東京 😀")).toBe("plain text, ✓ 東京 😀");
    expect(sanitizeText("\x1b[31mred\x1b[0m")).toBe("red");
    expect(sanitizeText("a\u{202e}b\u{2066}c\u{200b}d\u{e0000}e\u{fe0f}f")).toBe("abcdef");
    expect(sanitizeText("a\nb\tc\rd\x00e")).toBe("a\nb\tcde");
  });

  it.each(["\u{e0041}", "\u{e0100}", "🚀"])("holds a split surrogate pair for %s", (pair) => {
    const sanitizer = createTerminalSanitizer();
    expect(sanitizer.push("before" + pair.slice(0, 1))).toBe("before");
    expect(sanitizer.push(pair.slice(1) + "after")).toBe(pair === "🚀" ? "🚀after" : "after");
    expect(sanitizer.flush()).toBe("");
  });

  it("flushes a lone high surrogate only once and only in ground state", () => {
    const sanitizer = createTerminalSanitizer();
    expect(sanitizer.push("\ud800")).toBe("");
    expect(sanitizer.flush()).toBe("\ud800");
    expect(sanitizer.flush()).toBe("");
    expect(sanitizer.push("\x1b]title\ud800")).toBe("");
    expect(sanitizer.flush()).toBe("");
    expect(sanitizer.push("visible")).toBe("visible");
  });

  it("produces identical output for every two-way split point", () => {
    const sample =
      "pre\x1b[1;31m\u202e\u{e0041}hid\x1b[0m\u200b🚀\x1b]0;title\x07mid\x1bPdcs\x1b\\post\n\t\r\u{e0100}keep";
    const expected = sanitizeText(sample);
    expect(expected).toBe("prehid🚀midpost\n\tkeep");
    for (let cut = 1; cut < sample.length; cut++) {
      const sanitizer = createTerminalSanitizer();
      const got = sanitizer.push(sample.slice(0, cut)) + sanitizer.push(sample.slice(cut)) + sanitizer.flush();
      expect(got, `split at ${cut}`).toBe(expected);
    }
  });

  it("resets state on flush and handles empty chunks", () => {
    const sanitizer = createTerminalSanitizer();
    expect(sanitizer.push("")).toBe("");
    expect(sanitizer.push("\x1b[31")).toBe("");
    expect(sanitizer.flush()).toBe("");
    expect(sanitizer.push("")).toBe("");
    expect(sanitizer.push("visible")).toBe("visible");
    expect(sanitizer.flush()).toBe("");
  });

  it("discards very long OSC payloads in constant memory", () => {
    const input = "a\x1b]52;c;" + "A".repeat(100_000) + "\x07b";
    expect(sanitizeText(input)).toBe("ab");
  });
});
