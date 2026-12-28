import type { ITerminalInitOnlyOptions, ITerminalOptions } from "@xterm/xterm";

/** Stand-ins for xterm and its addons: a real terminal needs a canvas and layout. */
export const state = {
  throwOnOpen: false,
  webglThrows: false,
  dims: { rows: 30, cols: 100 } as { rows: number; cols: number } | undefined,
  terminals: [] as FakeTerminal[],
  webgl: [] as FakeWebgl[],
};

interface Addon {
  activate(term: FakeTerminal): void;
}

export class FakeTerminal {
  rows: number;
  cols: number;
  readonly options: ITerminalOptions;
  resets = 0;
  readonly writes: string[] = [];
  readonly pastes: string[] = [];
  readonly resizes: Array<readonly [number, number]> = [];
  disposed = false;
  private listeners: Array<(data: string) => void> = [];
  private keyListeners: Array<(event: { key: string }) => void> = [];
  constructor(options: ITerminalOptions & ITerminalInitOnlyOptions = {}) {
    this.options = { ...options };
    this.rows = options.rows ?? 24;
    this.cols = options.cols ?? 80;
    state.terminals.push(this);
  }
  loadAddon(addon: Addon): void {
    addon.activate(this);
  }
  open(el: HTMLElement): void {
    if (state.throwOnOpen) throw new Error("value must not be falsy");
    el.appendChild(document.createElement("div"));
  }
  onData(cb: (data: string) => void): { dispose(): void } {
    this.listeners.push(cb);
    return { dispose: () => (this.listeners = this.listeners.filter((l) => l !== cb)) };
  }
  emit(data: string): void {
    for (const l of this.listeners) l(data);
  }
  onKey(cb: (event: { key: string }) => void): { dispose(): void } {
    this.keyListeners.push(cb);
    return { dispose: () => (this.keyListeners = this.keyListeners.filter((l) => l !== cb)) };
  }
  /** Like xterm's keydown path: `onKey` fires, then `onData` with the same sequence. */
  key(data: string): void {
    for (const l of this.keyListeners) l({ key: data });
    this.emit(data);
  }
  write(data: string): void {
    this.writes.push(data);
  }
  paste(data: string): void {
    this.pastes.push(data);
    this.emit(data);
  }
  resize(cols: number, rows: number): void {
    this.cols = cols;
    this.rows = rows;
    this.resizes.push([rows, cols]);
  }
  reset(): void {
    this.resets += 1;
  }
  dispose(): void {
    this.disposed = true;
  }
}

export class FakeFit {
  activate(): void {}
  dispose(): void {}
  proposeDimensions(): { rows: number; cols: number } | undefined {
    return state.dims;
  }
}

export class FakeWebgl {
  disposed = false;
  private loss: Array<() => void> = [];
  constructor() {
    state.webgl.push(this);
  }
  activate(): void {
    if (state.webglThrows) throw new Error("WebGL2 not supported");
  }
  onContextLoss(cb: () => void): { dispose(): void } {
    this.loss.push(cb);
    return { dispose: () => (this.loss = []) };
  }
  loseContext(): void {
    for (const cb of [...this.loss]) cb();
  }
  dispose(): void {
    this.disposed = true;
  }
}

export class FakeResizeObserver {
  static readonly instances: FakeResizeObserver[] = [];
  readonly cb: () => void;
  readonly observed: Element[] = [];
  disconnected = false;
  constructor(cb: () => void) {
    this.cb = cb;
    FakeResizeObserver.instances.push(this);
  }
  observe(el: Element): void {
    this.observed.push(el);
  }
  unobserve(): void {}
  disconnect(): void {
    this.disconnected = true;
  }
}

export function resetFakes(): void {
  state.throwOnOpen = false;
  state.webglThrows = false;
  state.dims = { rows: 30, cols: 100 };
  state.terminals.length = 0;
  state.webgl.length = 0;
  FakeResizeObserver.instances.length = 0;
}
