import { vi } from "vitest";

/** Replaces `requestAnimationFrame` with a queue the test runs by hand. */
export function holdFrames(): { run: () => void; size: () => number } {
  const frames = new Map<number, FrameRequestCallback>();
  let nextHandle = 0;
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback): number => {
    nextHandle += 1;
    frames.set(nextHandle, cb);
    return nextHandle;
  });
  vi.stubGlobal("cancelAnimationFrame", (handle: number): void => {
    frames.delete(handle);
  });
  const run = (): void => {
    const pending = [...frames.values()];
    frames.clear();
    for (const cb of pending) cb(0);
  };
  return { run, size: () => frames.size };
}

export function last<T>(items: readonly T[]): T {
  const item = items.at(-1);
  if (item === undefined) throw new Error("nothing created yet");
  return item;
}

export function paste(el: Element, raw: string): Event {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  Object.defineProperty(event, "clipboardData", { value: { getData: () => raw } });
  el.dispatchEvent(event);
  return event;
}
