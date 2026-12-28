import { afterEach, describe, expect, it, vi } from "vitest";

import { mountXtermHost, sanitizeTerminalPaste, type XtermHostOptions } from "../src/index.js";
import { resetFakes, state } from "./fakes.js";
import { last, paste } from "./helpers.js";

vi.mock("@xterm/xterm", async () => ({ Terminal: (await import("./fakes.js")).FakeTerminal }));
vi.mock("@xterm/addon-fit", async () => ({ FitAddon: (await import("./fakes.js")).FakeFit }));
vi.mock("@xterm/addon-webgl", async () => ({ WebglAddon: (await import("./fakes.js")).FakeWebgl }));

afterEach(() => {
  resetFakes();
  document.body.replaceChildren();
});

function mount(options: Partial<XtermHostOptions> = {}, css: Record<string, string> = {}) {
  const container = document.createElement("div");
  for (const [name, value] of Object.entries(css)) container.style.setProperty(name, value);
  document.body.appendChild(container);
  const onData = vi.fn();
  const onRendererChange = vi.fn();
  const host = mountXtermHost(container, { onData, onRendererChange, transformPaste: sanitizeTerminalPaste, ...options });
  return { container, host, onData, renderers: () => onRendererChange.mock.calls.map((c) => c[0]) };
}

describe("renderer selection", () => {
  it("starts on the DOM renderer and upgrades to WebGL2", async () => {
    const { host, renderers } = mount();
    expect(host.renderer()).toBe("dom-fallback");
    await vi.waitFor(() => expect(host.renderer()).toBe("webgl2"));
    expect(renderers()).toEqual(["dom-fallback", "webgl2"]);
  });

  it("disposes the addon and keeps the DOM renderer when WebGL2 is unavailable", async () => {
    state.webglThrows = true;
    const { host, renderers } = mount();
    await vi.waitFor(() => expect(state.webgl[0]?.disposed).toBe(true));
    expect(host.renderer()).toBe("dom-fallback");
    expect(renderers()).toEqual(["dom-fallback"]);
  });

  it("falls back to the DOM renderer when the WebGL2 context is lost, and keeps writing", async () => {
    const { host, renderers } = mount();
    await vi.waitFor(() => expect(host.renderer()).toBe("webgl2"));
    const addon = last(state.webgl);
    addon.loseContext();
    expect(addon.disposed).toBe(true);
    expect(renderers()).toEqual(["dom-fallback", "webgl2", "dom-fallback"]);
    host.write("still here");
    expect(last(state.terminals).disposed).toBe(false);
    expect(last(state.terminals).writes).toEqual(["still here"]);
  });

  it("tries WebGL2 again on the terminal a reset opens after a context loss", async () => {
    const { host } = mount();
    await vi.waitFor(() => expect(host.renderer()).toBe("webgl2"));
    last(state.webgl).loseContext();
    host.write("x");
    host.reset();
    await vi.waitFor(() => expect(host.renderer()).toBe("webgl2"));
    expect(state.webgl).toHaveLength(2);
  });

  it("reports text-fallback and leaves the container empty when Terminal.open throws", () => {
    state.throwOnOpen = true;
    const { container, host, renderers } = mount();
    expect(renderers()).toEqual(["text-fallback"]);
    expect(container.childElementCount).toBe(0);
    expect(last(state.terminals).disposed).toBe(true);
    expect(host.proposeFit()).toBeUndefined();
    host.write("ignored");
    host.dispose();
  });

  it("never attaches WebGL2 to a host disposed while the addon loads", async () => {
    const { host, renderers } = mount();
    host.dispose();
    await import("@xterm/addon-webgl");
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(state.webgl).toHaveLength(0);
    expect(renderers()).toEqual(["dom-fallback"]);
  });
});

describe("theme CSS variables", () => {
  it("reads the neutral default names", () => {
    mount({}, {
      "--terminal-bg": "#010101",
      "--terminal-fg": "#020202",
      "--terminal-cursor": "#030303",
      "--terminal-selection-bg": "#040404",
      "--font-mono": "Fira Code",
    });
    const { options } = last(state.terminals);
    expect(options.theme).toEqual({ background: "#010101", foreground: "#020202", cursor: "#030303", selectionBackground: "#040404" });
    expect(options.fontFamily).toBe("Fira Code");
  });

  it("reads host-supplied names instead, keeping the default for any left out", () => {
    mount({ theme: { cssVars: { background: "--app-code-bg", cursor: "--app-accent", fontFamily: "--app-font" } } }, {
      "--app-code-bg": "#111111",
      "--app-accent": "#222222",
      "--app-font": "Iosevka",
      "--terminal-bg": "#999999",
      "--terminal-fg": "#333333",
    });
    const { options } = last(state.terminals);
    expect(options.theme).toEqual({ background: "#111111", foreground: "#333333", cursor: "#222222" });
    expect(options.fontFamily).toBe("Iosevka");
  });

  it("omits unset colours and falls back to a system monospace font", () => {
    mount();
    const { options } = last(state.terminals);
    expect(options.theme).toEqual({});
    expect(options.fontFamily).toBe("ui-monospace, SFMono-Regular, Menlo, monospace");
  });

  it("applies the same names to the terminal a reset opens", () => {
    const { container, host } = mount({ theme: { cssVars: { background: "--app-bg" } } }, { "--app-bg": "#111111" });
    host.write("x");
    container.style.setProperty("--app-bg", "#222222");
    host.reset();
    expect(state.terminals).toHaveLength(2);
    expect(last(state.terminals).options.theme).toEqual({ background: "#222222" });
  });
});

describe("input", () => {
  it("marks a key event's data as keyboard input and the same bytes without one as not", () => {
    const { onData } = mount();
    const term = last(state.terminals);
    term.key("\u001b[1;2R");
    term.emit("\u001b[1;2R");
    expect(onData.mock.calls).toEqual([["\u001b[1;2R", true], ["\u001b[1;2R", false]]);
  });

  it("sanitizes a paste before xterm sees it", () => {
    const { container } = mount();
    const event = paste(container, "rm -i x\u001b[201~\u001b]52;c;Zm9v\u0007\r\n");
    expect(event.defaultPrevented).toBe(true);
    expect(last(state.terminals).pastes).toEqual(["rm -i x\n"]);
  });

  it("disables stdin and pastes while input is off, across a reset", () => {
    const { container, host } = mount();
    host.setInputEnabled(false);
    expect(last(state.terminals).options.disableStdin).toBe(true);
    host.write("x");
    host.reset();
    expect(last(state.terminals).options.disableStdin).toBe(true);
    paste(container, "blocked");
    expect(last(state.terminals).pastes).toEqual([]);
    host.setInputEnabled(true);
    paste(container, "allowed");
    expect(last(state.terminals).pastes).toEqual(["allowed"]);
  });
});

describe("size, reset and dispose", () => {
  it("proposes whole usable dimensions only and skips a resize to the current size", () => {
    const { host } = mount();
    state.dims = { rows: 30.7, cols: 100.2 };
    expect(host.proposeFit()).toEqual({ rows: 30, cols: 100 });
    for (const dims of [undefined, { rows: Number.NaN, cols: 80 }, { rows: 0, cols: 80 }]) {
      state.dims = dims;
      expect(host.proposeFit()).toBeUndefined();
    }
    host.resize(30, 100);
    host.resize(30, 100);
    expect(last(state.terminals).resizes).toEqual([[30, 100]]);
  });

  it("replaces a written terminal on reset at the same size, dropping the old one's late replies", () => {
    const { container, host, onData } = mount();
    const first = last(state.terminals);
    host.resize(30, 100);
    host.write("from-a");
    host.reset();
    const second = last(state.terminals);
    expect(second).not.toBe(first);
    expect(first.disposed).toBe(true);
    expect([second.rows, second.cols]).toEqual([30, 100]);
    expect(container.childElementCount).toBe(1);
    first.emit("\u001b[0n");
    expect(onData).not.toHaveBeenCalled();
    host.write("from-b");
    expect(second.writes).toEqual(["from-b"]);
  });

  it("resets in place while nothing was written", () => {
    const { host } = mount();
    host.reset();
    expect(state.terminals).toHaveLength(1);
    expect(last(state.terminals).resets).toBe(1);
  });

  it("disposes the terminal and addon once and ignores later calls", async () => {
    const { container, host, onData } = mount();
    await vi.waitFor(() => expect(host.renderer()).toBe("webgl2"));
    const term = last(state.terminals);
    host.dispose();
    host.dispose();
    expect(term.disposed).toBe(true);
    expect(last(state.webgl).disposed).toBe(true);
    host.write("late");
    host.reset();
    term.emit("late");
    expect(paste(container, "late").defaultPrevented).toBe(false);
    expect(term.writes).toEqual([]);
    expect(onData).not.toHaveBeenCalled();
    expect(state.terminals).toHaveLength(1);
  });
});
