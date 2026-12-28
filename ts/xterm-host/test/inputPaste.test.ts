import { describe, expect, it } from "vitest";

import { pasteSanitizedIntoInput } from "../src/index.js";

function pasteEvent(raw: string): ClipboardEvent {
  const event = new Event("paste", { cancelable: true });
  Object.defineProperty(event, "clipboardData", { value: { getData: () => raw } });
  return event as ClipboardEvent;
}

describe("pasteSanitizedIntoInput", () => {
  it("replaces the selection with sanitized single-line text and moves the caret after it", () => {
    const input = document.createElement("input");
    input.value = "run OLD now";
    input.setSelectionRange(4, 7);
    const event = pasteEvent("echo hi\u001b[201~\r\nnext");
    expect(pasteSanitizedIntoInput(event, input)).toBe("run echo hi next now");
    expect(event.defaultPrevented).toBe(true);
    expect(input.value).toBe("run echo hi next now");
    expect([input.selectionStart, input.selectionEnd]).toEqual([16, 16]);
  });

  it("leaves the text alone when the clipboard is empty", () => {
    const input = document.createElement("input");
    input.value = "abc";
    input.setSelectionRange(1, 1);
    expect(pasteSanitizedIntoInput(pasteEvent(""), input)).toBe("abc");
  });
});
