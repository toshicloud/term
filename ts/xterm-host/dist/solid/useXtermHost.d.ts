import { type CreditedOutput } from "../creditedOutput.js";
import type { TerminalThemeOptions } from "../theme.js";
import { type TerminalRenderer, type XtermHost } from "../xtermHost.js";
export interface UseXtermHostOptions {
    readonly creditWindowBytes: number;
    readonly maxCharsPerFrame: number;
    /** See `XtermHostOptions.theme`. */
    readonly theme?: TerminalThemeOptions;
}
export interface XtermConnection {
    /** Every chunk xterm emits; see `XtermHostOptions.onData`. */
    readonly onData: (data: string, fromKeyboard: boolean) => void;
    /** The container was resized; only called when xterm mounted. */
    readonly fit: (host: XtermHost) => void;
    /** Runs once the host is mounted and observed. */
    readonly start?: (host: XtermHost) => void;
    /** Runs at teardown, before the host is disposed. */
    readonly dispose?: () => void;
}
export interface XtermMountOptions {
    /** Tracked: drives `XtermHost.setInputEnabled`. */
    readonly inputEnabled: () => boolean;
    /** Called once, right before xterm mounts. */
    readonly connect: () => XtermConnection;
}
/**
 * The xterm lifecycle shared by the terminal views: a frame-bounded credited output buffer in front
 * of the host, plus mount, `ResizeObserver` fit and teardown. Call during component setup.
 */
export declare function useXtermHost(hostOptions: UseXtermHostOptions): {
    renderer: import("solid-js").SourceAccessor<TerminalRenderer | "pending">;
    output: CreditedOutput;
    host: () => XtermHost | undefined;
    ref: (el: HTMLDivElement) => void;
    mount: (options: XtermMountOptions) => void;
};
