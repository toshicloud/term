/**
 * Inserts the sanitized clipboard text of `event` at the caret of the single-line `el` and
 * returns the new value, cancelling the browser's own insertion of the raw text. Sanitized newlines become spaces, so a paste never submits anything.
 */
export declare function pasteSanitizedIntoInput(event: ClipboardEvent, el: HTMLInputElement): string;
