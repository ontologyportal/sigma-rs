/**
 * The native app's `engine` URI scheme (crates/desktop), as the desktop and
 * mobile builds reach it: the engine at `/call`, GitHub sign-in at
 * `/github`, file storage at `/fs`, the KB project at `/project` and the
 * hosted site's API at `/site`. Only meaningful when `NATIVE_ENGINE` is set.
 */

/** Where the scheme is served: `engine://localhost` where the webview takes
 *  custom schemes (macOS, iOS, Linux), `http://engine.localhost` where the
 *  app's own pages are served from `tauri.localhost` (Windows, Android). */
const ORIGIN =
  typeof location !== "undefined" && location.hostname === "tauri.localhost"
    ? `${location.protocol}//engine.localhost`
    : "engine://localhost";

/** Whether this is the Android app. */
export const ANDROID =
  typeof navigator !== "undefined" && /Android/.test(navigator.userAgent);

/** Android's WebView hands an intercepted request to the app without its
 *  body, so there a call's body travels in the URL instead, in pieces the
 *  app joins back up (crates/desktop/src/url_body.rs). */
const BODY_IN_URL = ANDROID;

/** The most percent-encoded body text one request's URL carries. */
const PIECE = 32 * 1024;

let calls = 0;

export function nativeUrl(path: string): string {
  return ORIGIN + path;
}

/** The requests that carry `body` to `path`: one POST with the body, or on
 *  Android the URLs of its pieces, the last of which gets the reply. */
export function requests(
  path: string,
  body: string,
): { url: string; body?: string }[] {
  if (!BODY_IN_URL) return [{ url: nativeUrl(path), body }];
  const encoded = encodeURIComponent(body);
  // The page and the worker number their calls separately.
  const id = `${Math.random().toString(36).slice(2)}-${++calls}`;
  const out: { url: string }[] = [];
  let at = 0;
  do {
    let end = Math.min(at + PIECE, encoded.length);
    // Never cut a %XX escape in two.
    if (end < encoded.length) {
      if (encoded[end - 1] === "%") end -= 1;
      else if (encoded[end - 2] === "%") end -= 2;
    }
    const last = end >= encoded.length ? 1 : 0;
    out.push({
      url: `${nativeUrl(path)}?id=${id}&last=${last}&part=${encoded.slice(at, end)}`,
    });
    at = end;
  } while (at < encoded.length);
  return out;
}

/** The value of a reply, or its message thrown. */
function unwrap<T>(text: string): T {
  const reply = JSON.parse(text) as { ok?: T; err?: string };
  if (reply.err !== undefined) throw new Error(reply.err);
  return reply.ok as T;
}

/** One call, blocking until the app answers -- for a worker, whose engine
 *  calls are synchronous. */
export function nativeCallSync<T>(path: string, body: unknown): T {
  let text = "";
  for (const request of requests(path, JSON.stringify(body))) {
    const xhr = new XMLHttpRequest();
    xhr.open(request.body === undefined ? "GET" : "POST", request.url, false);
    xhr.send(request.body ?? null);
    if (xhr.status !== 200)
      throw new Error(`the app did not answer (${xhr.status})`);
    text = xhr.responseText;
  }
  return unwrap<T>(text);
}

/** One request to the app: the reply's value, or its message thrown. */
export async function nativeRequest<T>(
  path: string,
  body: unknown,
): Promise<T> {
  let text = "";
  for (const request of requests(path, JSON.stringify(body))) {
    const res = await fetch(request.url, {
      method: request.body === undefined ? "GET" : "POST",
      body: request.body,
    });
    if (!res.ok) throw new Error(`the app did not answer (${res.status})`);
    text = await res.text();
  }
  return unwrap<T>(text);
}

/** A hosted-site API request made by the app (crates/desktop/src/site.rs),
 *  as `fetch` would answer it: `body` makes it a JSON POST, `token` goes
 *  as a bearer token. */
export async function siteFetch(
  path: string,
  init: { body?: string; token?: string | null } = {},
): Promise<Response> {
  const reply = await nativeRequest<{
    status: number;
    body: string;
    retryAfter: string | null;
  }>("/site", { path, body: init.body, token: init.token ?? undefined });
  const headers = new Headers({ "Content-Type": "application/json" });
  if (reply.retryAfter) headers.set("Retry-After", reply.retryAfter);
  return new Response(reply.body, { status: reply.status, headers });
}

/** The Android app's `window.SigmaAndroid` (crates/desktop/gen/android,
 *  MainActivity.Bridge); absent everywhere else. */
interface AndroidBridge {
  setBusy(busy: boolean, label: string): void;
  setDarkTheme(dark: boolean): void;
}

const androidBridge = () =>
  (globalThis as { SigmaAndroid?: AndroidBridge }).SigmaAndroid;

/** Match the Android app's status and navigation bar icons to the page's
 *  theme, which may differ from the phone's. A no-op elsewhere. */
export function setDarkTheme(dark: boolean): void {
  androidBridge()?.setDarkTheme(dark);
}

/** How long the app stays "busy" after the last hold ends, so the gap
 *  between one test's proof and the next does not end the background work. */
const BUSY_GRACE_MS = 3000;
const holds: string[] = [];
let idle: ReturnType<typeof setTimeout> | undefined;

/** Tell the Android app that `label`'s work (e.g. "Proving") is in flight,
 *  so it keeps running if the user leaves the app; call the returned
 *  function when it ends. A no-op outside the Android app. */
export function holdBusy(label: string): () => void {
  const bridge = androidBridge();
  if (!bridge) return () => {};
  clearTimeout(idle);
  holds.push(label);
  bridge.setBusy(true, label);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    holds.splice(holds.indexOf(label), 1);
    if (holds.length) {
      bridge.setBusy(true, holds[holds.length - 1]);
      return;
    }
    idle = setTimeout(() => bridge.setBusy(false, label), BUSY_GRACE_MS);
  };
}
