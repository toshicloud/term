import { sanitizeText } from "./sanitize.js";
/**
 * Validate an external URL. Only `http:`, `https:`, and `mailto:` schemes are
 * accepted; returns the normalized URL or `null`.
 */
export function sanitizeExternalUrl(raw) {
    const cleaned = sanitizeText(raw).trim();
    if (cleaned.length === 0)
        return null;
    try {
        const parsed = new URL(cleaned);
        if (parsed.protocol === "http:" || parsed.protocol === "https:" || parsed.protocol === "mailto:") {
            return parsed.href;
        }
        return null;
    }
    catch {
        return null;
    }
}
/**
 * Strictly validate an OAuth / verification URL. Only `https:` URLs with a
 * non-empty hostname and no embedded credentials are accepted; all other schemes
 * (`http:`, `javascript:`, `data:`, etc.) and `user:pass@host` URLs are rejected.
 * Returns the normalized URL or `null`.
 */
export function sanitizeHttpsUrl(raw) {
    const cleaned = sanitizeText(raw).trim();
    if (cleaned.length === 0)
        return null;
    try {
        const parsed = new URL(cleaned);
        if (parsed.protocol === "https:" &&
            parsed.hostname.length > 0 &&
            parsed.username.length === 0 &&
            parsed.password.length === 0) {
            return parsed.href;
        }
        return null;
    }
    catch {
        return null;
    }
}
