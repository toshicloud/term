import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { createTerminalSanitizer, sanitizeTerminalOutput, sanitizeText } from "../src/index.js";

interface ParityCase {
  name: string;
  input: string;
  expected: string;
}

function decodeHex(hex: string): string {
  return Buffer.from(hex, "hex").toString("utf8");
}

const fixturePath = fileURLToPath(
  new URL("../../../crates/toshi-text-sanitize/testdata/parity_cases.tsv", import.meta.url),
);

function loadCases(): ParityCase[] {
  const lines = readFileSync(fixturePath, "utf8").split("\n");
  const cases: ParityCase[] = [];
  for (const [index, line] of lines.entries()) {
    if (line.length === 0 || line.startsWith("#")) continue;
    const fields = line.split("\t");
    const [name, inputHex, expectedHex] = fields;
    if (fields.length !== 3 || name === undefined || inputHex === undefined || expectedHex === undefined) {
      throw new Error(`invalid parity fixture line ${index + 1}: ${line}`);
    }
    cases.push({ name, input: decodeHex(inputHex), expected: decodeHex(expectedHex) });
  }
  return cases;
}

const cases = loadCases();

function streamChunks(chunks: readonly string[]): string {
  const sanitizer = createTerminalSanitizer();
  let out = "";
  for (const chunk of chunks) out += sanitizer.push(chunk);
  out += sanitizer.flush();
  return out;
}

function splitEvery(input: string, size: number): string[] {
  const chunks: string[] = [];
  for (let i = 0; i < input.length; i += size) chunks.push(input.slice(i, i + size));
  return chunks;
}

describe("shared Rust/TypeScript golden parity fixtures", () => {
  it("loads a comprehensive golden fixture set", () => {
    expect(cases.length).toBeGreaterThanOrEqual(400);
    expect(cases.some((c) => c.name === "csi-sgr")).toBe(true);
    expect(cases.some((c) => c.name === "bidi-controls")).toBe(true);
    expect(cases.some((c) => c.name === "tags-and-selectors")).toBe(true);
  });

  it.each(cases.map((c) => [c.name, c.input, c.expected] as const))(
    "%s matches Rust sanitize_text",
    (name, input, expected) => {
      expect(sanitizeText(input), `${name}: sanitizeText`).toBe(expected);
      expect(sanitizeTerminalOutput(input), `${name}: sanitizeTerminalOutput`).toBe(expected);

      const oneShot = createTerminalSanitizer();
      const oneShotOut = oneShot.push(input) + oneShot.flush();
      expect(oneShotOut, `${name}: one-shot createTerminalSanitizer`).toBe(expected);

      for (const size of [1, 2, 3]) {
        expect(streamChunks(splitEvery(input, size)), `${name}: streaming chunk size ${size}`).toBe(expected);
      }
    },
  );
});
