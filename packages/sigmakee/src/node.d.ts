/**
 * Node-side helpers for the `sigmakee/sdk` facade: the Vampire bridge (a
 * `spawnSync` of the `vampire` binary behind the engine's
 * `__sigmaRunVampireSync` global) and a file for `Session.openStore`.
 */
import type { StoreFileHandle, VampireBridge } from "./sdk";

/** A bridge running the `vampire` binary at `vampirePath` per problem. */
export function vampireBridge(opts?: { vampirePath?: string }): VampireBridge;
/** Install `bridge` as the global the engine's Vampire runner calls. */
export function installVampireBridge(bridge: VampireBridge): void;
/** Open (creating if absent) the file at `path` as a store for `Session.openStore`. */
export function storeFile(path: string): StoreFileHandle & { close(): void };
