import { describe, expect, it } from "vitest";

import { sanitizeExternalUrl, sanitizeHttpsUrl } from "../src/index.js";

describe("sanitizeExternalUrl", () => {
  it("accepts http, https, and mailto URLs", () => {
    expect(sanitizeExternalUrl("https://example.com/path?q=1#frag")).toBe("https://example.com/path?q=1#frag");
    expect(sanitizeExternalUrl("http://example.com")).toBe("http://example.com/");
    expect(sanitizeExternalUrl("mailto:user@example.com")).toBe("mailto:user@example.com");
    expect(sanitizeExternalUrl("  https://example.com  ")).toBe("https://example.com/");
    expect(sanitizeExternalUrl("\x1b[31mhttps://example.com\x1b[0m")).toBe("https://example.com/");
    expect(sanitizeExternalUrl("https://exa\u200bmple.com")).toBe("https://example.com/");
  });

  it("rejects javascript, data, file, and malformed URLs", () => {
    expect(sanitizeExternalUrl("javascript:alert(1)")).toBeNull();
    expect(sanitizeExternalUrl("JAVASCRIPT:alert(1)")).toBeNull();
    expect(sanitizeExternalUrl("java\nscript:alert(1)")).toBeNull();
    expect(sanitizeExternalUrl("\x00javascript:alert(1)")).toBeNull();
    expect(sanitizeExternalUrl("\u200bjavascript:alert(1)")).toBeNull();
    expect(sanitizeExternalUrl("data:text/html,<script>alert(1)</script>")).toBeNull();
    expect(sanitizeExternalUrl("file:///etc/passwd")).toBeNull();
    expect(sanitizeExternalUrl("vbscript:msgbox(1)")).toBeNull();
    expect(sanitizeExternalUrl("not a url")).toBeNull();
    expect(sanitizeExternalUrl("")).toBeNull();
    expect(sanitizeExternalUrl("   ")).toBeNull();
    expect(sanitizeExternalUrl("\u200b\u202e")).toBeNull();
  });
});

describe("sanitizeHttpsUrl", () => {
  it("accepts https URLs without credentials", () => {
    expect(sanitizeHttpsUrl("https://example.com/a")).toBe("https://example.com/a");
    expect(sanitizeHttpsUrl("https://example.com:8443/x")).toBe("https://example.com:8443/x");
    expect(sanitizeHttpsUrl("HTTPS://EXAMPLE.COM/Path")).toBe("https://example.com/Path");
    expect(sanitizeHttpsUrl("\x1b[32mhttps://example.com/\u200b")).toBe("https://example.com/");
  });

  it("rejects non-https, credentialed, and javascript URLs", () => {
    expect(sanitizeHttpsUrl("http://example.com")).toBeNull();
    expect(sanitizeHttpsUrl("mailto:user@example.com")).toBeNull();
    expect(sanitizeHttpsUrl("https://user:pass@example.com")).toBeNull();
    expect(sanitizeHttpsUrl("https://user@example.com")).toBeNull();
    expect(sanitizeHttpsUrl("javascript:alert(1)")).toBeNull();
    expect(sanitizeHttpsUrl("\x1b[32mjavascript:alert(1)\u200b")).toBeNull();
    expect(sanitizeHttpsUrl("data:text/html,<script>")).toBeNull();
    expect(sanitizeHttpsUrl("relative/path")).toBeNull();
    expect(sanitizeHttpsUrl("https://")).toBeNull();
    expect(sanitizeHttpsUrl("")).toBeNull();
    expect(sanitizeHttpsUrl("\u202e")).toBeNull();
  });
});
