import { createBoundedWriteBatcher } from "./protocol.js";

/** Pending output at which a stream stops pulling until frames drain it. */
export const DEFAULT_CREDIT_WINDOW_BYTES = 262144;
/** Most output characters written per animation frame. */
export const DEFAULT_MAX_CHUNK_CHARS_PER_FRAME = 32768;

export interface CreditedOutputOptions {
  readonly highWaterBytes: number;
  readonly maxCharsPerFrame: number;
  readonly write: (chunk: string) => void;
}

export interface CreditedOutput {
  enqueue(chunk: string): void;
  flushNow(): void;
  clear(): void;
  dispose(): void;
  isBackpressured(): boolean;
  /**
   * Resolves at once while the credit window has room; otherwise once frames drain it below the
   * high-water mark, the output is flushed or cleared, or `signal` aborts.
   */
  waitForCredit(signal: AbortSignal): Promise<void>;
}

/** A frame-bounded write batcher plus the CREDIT waiters a stream loop parks on while it is full. */
export function createCreditedOutput(options: CreditedOutputOptions): CreditedOutput {
  const waiters: Array<() => void> = [];
  const release = (): void => {
    for (const resolve of waiters.splice(0)) resolve();
  };
  const batcher = createBoundedWriteBatcher({
    highWaterBytes: options.highWaterBytes,
    maxCharsPerFrame: options.maxCharsPerFrame,
    onFlush: (chunk) => {
      options.write(chunk);
      if (!batcher.isBackpressured()) release();
    },
  });
  return {
    enqueue: (chunk) => batcher.enqueue(chunk),
    flushNow: () => {
      batcher.flushNow();
      release();
    },
    clear: () => {
      batcher.clear();
      release();
    },
    dispose: () => {
      batcher.dispose();
      release();
    },
    isBackpressured: () => batcher.isBackpressured(),
    waitForCredit: (signal) =>
      new Promise<void>((resolve) => {
        if (signal.aborted || !batcher.isBackpressured()) {
          resolve();
          return;
        }
        const done = (): void => {
          signal.removeEventListener("abort", done);
          resolve();
        };
        waiters.push(done);
        signal.addEventListener("abort", done, { once: true });
      }),
  };
}