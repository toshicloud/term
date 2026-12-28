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
export declare const DEFAULT_TERMINAL_CSS_VARS: TerminalCssVars;
/** Reads the configured properties from `el`; an unset colour is left out, so xterm keeps its own default. */
export declare function resolveTerminalTheme(el: HTMLElement, options?: TerminalThemeOptions): {
    readonly fontFamily: string;
    readonly theme: ITheme;
};
