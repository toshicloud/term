import { sanitizeTerminalPaste } from "./protocol.js";

/**
 * Inserts the sanitized clipboard text of `event` at the caret of the single-line `el` and
 * returns the new value. Sanitized newlines become spaces, so a paste never submits anything.
 */
export function pasteSanitizedIntoInput(event: ClipboardEvent, el: HTMLInputElement): string {
  const safe = sanitizeTerminalPaste(event.clipboardData?.getData("text/plain") ?? "").replace(/\n/g, " ");
  const start = el.selectionStart ?? el.value.length;
  const end = el.selectionEnd ?? start;
  const next = el.value.slice(0, start) + safe + el.value.slice(end);
  el.value = next;
  el.setSelectionRange(start + safe.length, start + safe.length);
  return next;
}