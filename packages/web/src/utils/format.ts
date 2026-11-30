/** Small formatting helpers shared by every view. Imports nothing. */

const HTML_ENTITIES: Record<string, string> = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
};

/** HTML-escape `s` for text content (`&`, `<`, `>`). */
export const esc = (s: unknown): string =>
  String(s).replace(/[&<>]/g, (c) => HTML_ENTITIES[c] ?? c);

/** HTML-escape `s` for a double-quoted attribute value. */
export const escAttr = (s: unknown): string => esc(s).replace(/"/g, "&quot;");

/** `n` with locale thousands separators. */
export const fmtNum = (n: unknown): string => Number(n).toLocaleString();

const COMPACT = new Intl.NumberFormat(undefined, { notation: "compact" });

/** `n` abbreviated for tight spaces like badges: exact below 1,000, then
 *  "1.2K", "12K", "1.2M" -- never more than four characters. */
export const fmtCount = (n: number): string => COMPACT.format(n);

/** `d` as a short locale date ("Jan 5, 2026"). */
export const fmtDate = (d: Date): string =>
  d.toLocaleDateString(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
  });

/** `d` as a locale time of day with seconds ("3:04:05 PM"). */
export const fmtTime = (d: Date): string =>
  d.toLocaleTimeString(undefined, {
    hour: "numeric",
    minute: "2-digit",
    second: "2-digit",
  });

/** `bytes` as a human-readable size -- KB for anything under 1 MB (matching
 *  the loaded-constituent list's units), MB above that: the mapping files
 *  run into the tens of megabytes, where an all-KB number is unreadable. */
export function formatSize(bytes: number): string {
  return bytes >= 1e6
    ? `${(bytes / 1e6).toFixed(1)} MB`
    : `${Math.round(bytes / 1000)} KB`;
}

/** Trigger a real browser download of `blob` as `name`. */
export function downloadBlob(name: string, blob: Blob): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

/** Trigger a real browser download of `text` as `name`. */
export function downloadText(name: string, text: string): void {
  downloadBlob(name, new Blob([text], { type: "text/plain" }));
}

/** The message of a thrown value, whatever its shape. */
export function errMsg(e: unknown): string {
  return String((e as { message?: unknown })?.message ?? e);
}

/** Whether `name` can name a new local file: non-empty, no path separators
 *  or control characters, and not `.` or `..`. */
export function isPlainFileName(name: string): boolean {
  return (
    !!name &&
    !/[\\/:]/.test(name) &&
    ![...name].some((c) => c.charCodeAt(0) < 32) &&
    name !== "." &&
    name !== ".."
  );
}
