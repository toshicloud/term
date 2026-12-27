/**
 * Validate an external URL. Only `http:`, `https:`, and `mailto:` schemes are
 * accepted; returns the normalized URL or `null`.
 */
export declare function sanitizeExternalUrl(raw: string): string | null;
/**
 * Strictly validate an OAuth / verification URL. Only `https:` URLs with a
 * non-empty hostname and no embedded credentials are accepted; all other schemes
 * (`http:`, `javascript:`, `data:`, etc.) and `user:pass@host` URLs are rejected.
 * Returns the normalized URL or `null`.
 */
export declare function sanitizeHttpsUrl(raw: string): string | null;
