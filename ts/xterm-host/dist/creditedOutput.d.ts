/** Pending output at which a stream stops pulling until frames drain it. */
export declare const DEFAULT_CREDIT_WINDOW_BYTES = 262144;
/** Most output characters written per animation frame. */
export declare const DEFAULT_MAX_CHUNK_CHARS_PER_FRAME = 32768;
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
export declare function createCreditedOutput(options: CreditedOutputOptions): CreditedOutput;
