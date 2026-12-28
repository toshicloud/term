import { createBoundedWriteBatcher } from "./protocol.js";
/** Pending output at which a stream stops pulling until frames drain it. */
export const DEFAULT_CREDIT_WINDOW_BYTES = 262144;
/** Most output characters written per animation frame. */
export const DEFAULT_MAX_CHUNK_CHARS_PER_FRAME = 32768;
/** A frame-bounded write batcher plus the CREDIT waiters a stream loop parks on while it is full. */
export function createCreditedOutput(options) {
    const waiters = [];
    const release = () => {
        for (const resolve of waiters.splice(0))
            resolve();
    };
    const batcher = createBoundedWriteBatcher({
        highWaterBytes: options.highWaterBytes,
        maxCharsPerFrame: options.maxCharsPerFrame,
        onFlush: (chunk) => {
            options.write(chunk);
            if (!batcher.isBackpressured())
                release();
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
        waitForCredit: (signal) => new Promise((resolve) => {
            if (signal.aborted || !batcher.isBackpressured()) {
                resolve();
                return;
            }
            const done = () => {
                signal.removeEventListener("abort", done);
                resolve();
            };
            waiters.push(done);
            signal.addEventListener("abort", done, { once: true });
        }),
    };
}
