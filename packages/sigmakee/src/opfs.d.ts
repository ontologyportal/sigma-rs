/**
 * A store directory over the browser's origin-private file system, for
 * `Session.openStoreDir`. Dedicated workers only.
 */
import type { StoreDirHandle } from "./sdk";

/** An opened pool of OPFS files acting as one store directory. */
export interface OpfsStoreDir {
  /** The directory to pass to `Session.openStoreDir`. */
  dir: StoreDirHandle;
  /** Make sure at least `spare` unused files are ready. Call before each `persist`. */
  reserve(spare: number): Promise<void>;
  /** The store's live files and their sizes. */
  files(): { name: string; size: number }[];
  /** Fill `buffer` from the live file called `name`, starting at `at`. */
  readFile(name: string, buffer: Uint8Array, at: number): void;
  /** Release every file handle. Close the session's store first. */
  close(): void;
}

/** Open `directory` as a store directory, creating pooled files up to `capacity` (default 24). */
export function opfsStoreDir(
  directory: FileSystemDirectoryHandle,
  options?: { capacity?: number },
): Promise<OpfsStoreDir>;

/** Delete the store kept in `directory`. No store directory may be open on it. */
export function removeOpfsStore(
  directory: FileSystemDirectoryHandle,
): Promise<void>;
