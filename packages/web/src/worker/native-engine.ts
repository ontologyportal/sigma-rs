/**
 * The desktop build's stand-in for the sigmakee wasm module (`sigmakee`'s
 * `engine.js`): the same exports -- `Session`, `Config`, `WasmLsp` and the
 * pure functions -- each forwarding to the desktop app's native engine
 * (crates/desktop) instead of running wasm.
 *
 * Swapped in at build time by vite.config.ts's desktop mode, so the SDK
 * facade and the worker's handlers run unchanged over it. Every call is a
 * synchronous request to the app's `engine` URI scheme: the worker may
 * block, which keeps the engine calls synchronous exactly like the wasm
 * binding's, and the engine runs natively behind them.
 */

import { nativeCallSync } from "../services/native";

type Target = "engine" | "session" | "lsp";

function engineCall(
  target: Target,
  id: number,
  method: string,
  args: unknown[],
): unknown {
  return nativeCallSync("/call", { target, id, method, args });
}

/** Engine objects are freed when their JS handle is collected, as
 *  wasm-bindgen frees its objects. */
const released = new FinalizationRegistry<{ method: string; id: number }>(
  ({ method, id }) => {
    try {
      engineCall("engine", 0, method, [id]);
    } catch {
      /* the engine is gone with the page */
    }
  },
);

const sessionIds = new WeakMap<object, number>();

/** No module to instantiate: the engine is already running. */
export default async function init(): Promise<void> {}

/** Prover settings, as the form sets them; sent whole to `configure`. */
export class Config {
  [key: string]: unknown;

  static selectionDefaults(): unknown {
    return engineCall("engine", 0, "selectionDefaults", []);
  }

  static strategyPresets(): unknown {
    return engineCall("engine", 0, "strategyPresets", []);
  }
}

function sessionId(session: object): number {
  const id = sessionIds.get(session);
  if (id === undefined) throw new Error("not an engine session");
  return id;
}

/** A knowledge base plus provers, in the native engine. The object the
 *  constructor returns is a proxy forwarding every method but `configure`,
 *  `snapshot`, `restore` and `free` as is. */
export class Session {
  constructor() {
    const id = engineCall("engine", 0, "newSession", []) as number;
    const proxy = new Proxy(this, {
      get(target, name, receiver) {
        if (typeof name !== "string" || name in target)
          return Reflect.get(target, name, receiver);
        // Not a thenable: an awaited session must resolve to itself.
        if (name === "then") return undefined;
        return (...args: unknown[]) => engineCall("session", id, name, args);
      },
    });
    sessionIds.set(proxy, id);
    released.register(proxy, { method: "freeSession", id }, proxy);
    return proxy;
  }

  configure(config: Config): void {
    engineCall("session", sessionId(this), "configure", [{ ...config }]);
  }

  /** The engine keeps the snapshot on disk; its bytes here are a receipt
   *  for it, which {@link restore} takes back. */
  snapshot(): Uint8Array<ArrayBuffer> {
    const receipt = engineCall("session", sessionId(this), "snapshot", []);
    return new TextEncoder().encode(receipt as string);
  }

  restore(receipt: Uint8Array): void {
    engineCall("session", sessionId(this), "restore", [
      new TextDecoder().decode(receipt),
    ]);
  }

  free(): void {
    released.unregister(this);
    engineCall("engine", 0, "freeSession", [sessionId(this)]);
  }
}

/** The language server over a session's knowledge base. */
export class WasmLsp {
  readonly #id: number;

  constructor(session: Session) {
    this.#id = engineCall("engine", 0, "newLsp", [
      sessionId(session),
    ]) as number;
    released.register(this, { method: "freeLsp", id: this.#id }, this);
  }

  handleMessage(json: string): string[] {
    return engineCall("lsp", this.#id, "handleMessage", [json]) as string[];
  }

  flushReloads(force: boolean): string[] {
    return engineCall("lsp", this.#id, "flushReloads", [force]) as string[];
  }

  free(): void {
    released.unregister(this);
    engineCall("engine", 0, "freeLsp", [this.#id]);
  }
}

export function sumoSymbols(): unknown {
  return engineCall("engine", 0, "sumoSymbols", []);
}

export function parseTest(name: string, text: string): unknown {
  return engineCall("engine", 0, "parseTest", [name, text]);
}

export function parseTptpTest(
  name: string,
  text: string,
  remap?: boolean,
): unknown {
  return engineCall("engine", 0, "parseTptpTest", [name, text, remap]);
}
