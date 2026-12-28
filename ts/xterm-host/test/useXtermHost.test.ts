import { render } from "@solidjs/web";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useXtermHost, type UseXtermHostOptions, type XtermConnection } from "../src/solid/index.js";
import { FakeResizeObserver, resetFakes, state } from "./fakes.js";
import { holdFrames, last, paste } from "./helpers.js";

vi.mock("@xterm/xterm", async () => ({ Terminal: (await import("./fakes.js")).FakeTerminal }));
vi.mock("@xterm/addon-fit", async () => ({ FitAddon: (await import("./fakes.js")).FakeFit }));
vi.mock("@xterm/addon-webgl", async () => ({ WebglAddon: (await import("./fakes.js")).FakeWebgl }));

afterEach(() => {
  vi.unstubAllGlobals();
  resetFakes();
  document.body.replaceChildren();
});

function renderHost(options: Partial<UseXtermHostOptions> = {}, connection: Partial<XtermConnection> = {}) {
  const [inputEnabled, setInputEnabled] = createSignal(true);
  const onData = vi.fn();
  const fit = vi.fn();
  const root = document.createElement("div");
  const el = document.createElement("div");
  el.style.setProperty("--app-bg", "#111111");
  document.body.appendChild(root);
  let xterm: ReturnType<typeof useXtermHost> | undefined;
  const unmount = render(() => {
    xterm = useXtermHost({ creditWindowBytes: 6, maxCharsPerFrame: 3, ...options });
    xterm.ref(el);
    xterm.mount({ inputEnabled, connect: () => ({ onData, fit, ...connection }) });
    return el;
  }, root);
  flush();
  if (xterm === undefined) throw new Error("component did not run");
  return { xterm, el, onData, fit, setInputEnabled, unmount };
}

describe("useXtermHost", () => {
  it("mounts once settled, tracks the renderer and forwards input and sanitized pastes", async () => {
    const start = vi.fn();
    const { xterm, el, onData, unmount } = renderHost({}, { start });
    expect(start).toHaveBeenCalledExactlyOnceWith(xterm.host());
    await vi.waitFor(() => {
      flush();
      expect(xterm.renderer()).toBe("webgl2");
    });
    last(state.webgl).loseContext();
    flush();
    expect(xterm.renderer()).toBe("dom-fallback");
    last(state.terminals).key("a");
    paste(el, "b\u001b[201~");
    expect(onData.mock.calls).toEqual([["a", true], ["b", false]]);
    unmount();
  });

  it("passes the theme option to the terminal", () => {
    const { unmount } = renderHost({ theme: { cssVars: { background: "--app-bg" } } });
    expect(last(state.terminals).options.theme).toEqual({ background: "#111111" });
    unmount();
  });

  it("writes frame-bounded output into xterm", () => {
    const frames = holdFrames();
    const { xterm, unmount } = renderHost();
    xterm.output.enqueue("abcdefg");
    expect(xterm.output.isBackpressured()).toBe(true);
    frames.run();
    frames.run();
    expect(last(state.terminals).writes).toEqual(["abc", "def"]);
    expect(xterm.output.isBackpressured()).toBe(false);
    unmount();
  });

  it("follows inputEnabled", () => {
    const { setInputEnabled, unmount } = renderHost();
    const term = last(state.terminals);
    expect(term.options.disableStdin).toBe(false);
    setInputEnabled(false);
    flush();
    expect(term.options.disableStdin).toBe(true);
    unmount();
  });

  it("fits from the ResizeObserver, which a text-fallback host never gets", () => {
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    const first = renderHost();
    const observer = last(FakeResizeObserver.instances);
    expect(observer.observed).toEqual([first.el]);
    observer.cb();
    expect(first.fit).toHaveBeenCalledExactlyOnceWith(first.xterm.host());
    first.unmount();

    state.throwOnOpen = true;
    const second = renderHost();
    expect(second.xterm.renderer()).toBe("text-fallback");
    expect(FakeResizeObserver.instances).toHaveLength(1);
    second.unmount();
  });

  it("tears down connection, observer, host, output and credit waiters on unmount", async () => {
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    const frames = holdFrames();
    const term = (): { disposed: boolean; writes: string[] } => last(state.terminals);
    const disposedBefore: boolean[] = [];
    const { xterm, unmount } = renderHost({}, { dispose: () => disposedBefore.push(term().disposed) });
    xterm.output.enqueue("abcdefghi");
    const credit = xterm.output.waitForCredit(new AbortController().signal);
    unmount();
    flush();
    await credit;
    expect(disposedBefore).toEqual([false]);
    expect(term().disposed).toBe(true);
    expect(last(FakeResizeObserver.instances).disconnected).toBe(true);
    expect(xterm.host()).toBeUndefined();
    expect(frames.size()).toBe(0);
    xterm.output.enqueue("late");
    frames.run();
    expect(term().writes).toEqual([]);
  });
});
