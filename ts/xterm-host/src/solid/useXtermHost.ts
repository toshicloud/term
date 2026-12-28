import { createEffect, createSignal, onCleanup, onSettled, untrack } from "solid-js";

import { createCreditedOutput, type CreditedOutput } from "../creditedOutput.js";
import { sanitizeTerminalPaste } from "../protocol.js";
import type { TerminalThemeOptions } from "../theme.js";
import { mountXtermHost, type TerminalRenderer, type XtermHost } from "../xtermHost.js";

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
export function useXtermHost(hostOptions: UseXtermHostOptions) {
  const [renderer, setRenderer] = createSignal<TerminalRenderer | "pending">("pending");
  let host: XtermHost | undefined;
  let element: HTMLDivElement | undefined;

  // At most `maxCharsPerFrame` reaches xterm per frame; a full credit window lets a stream loop
  // wait until frames drain it.
  const output: CreditedOutput = createCreditedOutput({
    highWaterBytes: hostOptions.creditWindowBytes,
    maxCharsPerFrame: hostOptions.maxCharsPerFrame,
    write: (chunk) => host?.write(chunk),
  });
  onCleanup(() => output.dispose());

  /** Registers input gating and the mount at this point of the caller's setup; call once. */
  const mount = (options: XtermMountOptions): void => {
    createEffect(options.inputEnabled, (enabled) => {
      host?.setInputEnabled(enabled);
    });

    onSettled(() => {
      const el = element;
      if (el === undefined) return;
      const connection = options.connect();
      const mounted = mountXtermHost(el, {
        onData: connection.onData,
        onRendererChange: (next) => setRenderer(next),
        transformPaste: sanitizeTerminalPaste,
        ...(hostOptions.theme === undefined ? {} : { theme: hostOptions.theme }),
      });
      host = mounted;
      mounted.setInputEnabled(untrack(options.inputEnabled));
      let observer: ResizeObserver | undefined;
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
    host: (): XtermHost | undefined => host,
    ref: (el: HTMLDivElement): void => {
      element = el;
    },
    mount,
  };
}
