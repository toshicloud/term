import { afterEach, describe, expect, it, vi } from "vitest";

import { createCreditedOutput } from "../src/index.js";
import { holdFrames } from "./helpers.js";

afterEach(() => {
  vi.unstubAllGlobals();
});

/** Settled state of `promise` after the pending microtasks ran. */
async function settled(promise: Promise<void>): Promise<boolean> {
  let done = false;
  void promise.then(() => (done = true));
  for (let i = 0; i < 5; i += 1) await Promise.resolve();
  return done;
}

function setup() {
  const frames = holdFrames();
  const written: string[] = [];
  const output = createCreditedOutput({ highWaterBytes: 6, maxCharsPerFrame: 3, write: (chunk) => written.push(chunk) });
  return { frames, written, output, signal: new AbortController().signal };
}

describe("createCreditedOutput", () => {
  it("grants credit at once below the high-water mark", async () => {
    const { output, signal } = setup();
    output.enqueue("abcde");
    expect(output.isBackpressured()).toBe(false);
    expect(await settled(output.waitForCredit(signal))).toBe(true);
  });

  it("parks at the high-water mark until frames drain below it", async () => {
    const { frames, written, output, signal } = setup();
    output.enqueue("abcdefghi");
    const credit = output.waitForCredit(signal);
    expect(output.isBackpressured()).toBe(true);
    frames.run();
    expect(written).toEqual(["abc"]);
    expect(await settled(credit)).toBe(false);
    frames.run();
    expect(written).toEqual(["abc", "def"]);
    expect(await settled(credit)).toBe(true);
  });

  it.each(["flushNow", "clear", "dispose"] as const)("releases every waiter on %s", async (method) => {
    const { written, output, signal } = setup();
    output.enqueue("abcdefghi");
    const waits = Promise.all([output.waitForCredit(signal), output.waitForCredit(signal)]).then(() => {});
    output[method]();
    expect(await settled(waits)).toBe(true);
    expect(output.isBackpressured()).toBe(false);
    expect(written).toEqual(method === "flushNow" ? ["abcdefghi"] : []);
  });

  it("releases a waiter whose signal aborts, or already has, while output stays pending", async () => {
    const { output } = setup();
    output.enqueue("abcdefghi");
    const controller = new AbortController();
    const credit = output.waitForCredit(controller.signal);
    expect(await settled(credit)).toBe(false);
    controller.abort();
    expect(await settled(credit)).toBe(true);
    expect(await settled(output.waitForCredit(controller.signal))).toBe(true);
    expect(output.isBackpressured()).toBe(true);
  });
});
