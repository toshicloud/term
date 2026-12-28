import type { ITheme } from "@xterm/xterm";

/** Names of the CSS custom properties read from the terminal container when xterm opens. */
export interface TerminalCssVars {
  readonly background: string;
  readonly foreground: string;
  readonly cursor: string;
  readonly selectionBackground: string;
  readonly fontFamily: string;
}

export interface TerminalThemeOptions {
  /** Overrides individual names; anything left out keeps its `DEFAULT_TERMINAL_CSS_VARS` name. */
  readonly cssVars?: Partial<TerminalCssVars>;
}

export const DEFAULT_TERMINAL_CSS_VARS: TerminalCssVars = {
  background: "--terminal-bg",
  foreground: "--terminal-fg",
  cursor: "--terminal-cursor",
  selectionBackground: "--terminal-selection-bg",
  fontFamily: "--font-mono",
};

const DEFAULT_FONT_FAMILY = "ui-monospace, SFMono-Regular, Menlo, monospace";

/** Reads the configured properties from `el`; an unset colour is left out, so xterm keeps its own default. */
export function resolveTerminalTheme(
  el: HTMLElement,
  options?: TerminalThemeOptions,
): { readonly fontFamily: string; readonly theme: ITheme } {
  const style = getComputedStyle(el);
  const read = (key: keyof TerminalCssVars): string | undefined => {
    const value = style.getPropertyValue(options?.cssVars?.[key] ?? DEFAULT_TERMINAL_CSS_VARS[key]).trim();
    return value.length > 0 ? value : undefined;
  };
  const background = read("background");
  const foreground = read("foreground");
  const cursor = read("cursor");
  const selectionBackground = read("selectionBackground");
  return {
    fontFamily: read("fontFamily") ?? DEFAULT_FONT_FAMILY,
    theme: {
      ...(background === undefined ? {} : { background }),
      ...(foreground === undefined ? {} : { foreground }),
      ...(cursor === undefined ? {} : { cursor }),
      ...(selectionBackground === undefined ? {} : { selectionBackground }),
    },
  };
}
