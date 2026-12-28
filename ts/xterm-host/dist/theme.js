export const DEFAULT_TERMINAL_CSS_VARS = {
    background: "--terminal-bg",
    foreground: "--terminal-fg",
    cursor: "--terminal-cursor",
    selectionBackground: "--terminal-selection-bg",
    fontFamily: "--font-mono",
};
const DEFAULT_FONT_FAMILY = "ui-monospace, SFMono-Regular, Menlo, monospace";
/** Reads the configured properties from `el`; an unset colour is left out, so xterm keeps its own default. */
export function resolveTerminalTheme(el, options) {
    const style = getComputedStyle(el);
    const read = (key) => {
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
