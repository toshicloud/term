import { createEffect, createSignal, onCleanup, onSettled, untrack } from "solid-js";
import { createCreditedOutput } from "../creditedOutput.js";
import { sanitizeTerminalPaste } from "../protocol.js";
import { mountXtermHost } from "../xtermHost.js";
/**
 * The xterm lifecycle shared by the terminal views: a frame-bounded credited output buffer in front
 * of the host, plus mount, `ResizeObserver` fit and teardown. Call during component setup.
 */
export function useXtermHost(hostOptions) {
    const [renderer, setRenderer] = createSignal("pending");
    let host;
    let element;
    // At most `maxCharsPerFrame` reaches xterm per frame; a full credit window lets a stream loop
    // wait until frames drain it.
    const output = createCreditedOutput({
        highWaterBytes: hostOptions.creditWindowBytes,
        maxCharsPerFrame: hostOptions.maxCharsPerFrame,
        write: (chunk) => host?.write(chunk),
    });
    onCleanup(() => output.dispose());
    /** Registers input gating and the mount at this point of the caller's setup; call once. */
    const mount = (options) => {
        createEffect(options.inputEnabled, (enabled) => {
            host?.setInputEnabled(enabled);
        });
        onSettled(() => {
            const el = element;
            if (el === undefined)
                return;
            const connection = options.connect();
            const mounted = mountXtermHost(el, {
                onData: connection.onData,
                onRendererChange: (next) => setRenderer(next),
                transformPaste: sanitizeTerminalPaste,
                ...(hostOptions.theme === undefined ? {} : { theme: hostOptions.theme }),
            });
            host = mounted;
            mounted.setInputEnabled(untrack(options.inputEnabled));
            let observer;
            if (mounted.renderer() !== "text-fallback" && typeof ResizeObserver !== "undefined") {
                observer = new ResizeObserver(() => connection.fit(mounted));
                observer.observe(el);
            }
            connection.start?.(mounted);
            return () => {
                connection.dispose?.();
                observer?.disconnect();
                host = undefined;
                mounted.dispose();
            };
        });
    };
    return {
        renderer,
        output,
        host: () => host,
        ref: (el) => {
            element = el;
        },
        mount,
    };
}
