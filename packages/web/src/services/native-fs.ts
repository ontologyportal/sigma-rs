/**
 * The native apps' stand-in for the origin private file system: a directory
 * handle whose operations go to the app (crates/desktop/src/native_fs.rs),
 * so the UI's files -- the library, local edits, recorded findings -- are
 * ordinary files in the app's data folder rather than browser storage.
 *
 * Implements the part of `FileSystemDirectoryHandle` / `FileSystemFileHandle`
 * the app uses; `boot.opfsRoot` is one of these in the native builds.
 */

import { nativeRequest } from "./native";

type Path = string[];

/** One file operation; the app's `KindError: message` errors come back as
 *  the DOMException the browser API would throw. */
async function fs<T>(op: string, path: Path, extra: object = {}): Promise<T> {
  try {
    return await nativeRequest<T>("/fs", { op, path, ...extra });
  } catch (e) {
    const message =
      typeof (e as Error)?.message === "string"
        ? (e as Error).message
        : String(e);
    const kind = /^(\w+Error): ([\s\S]*)$/.exec(message);
    throw kind ? new DOMException(kind[2], kind[1]) : e;
  }
}

function toBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000)
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
}

function fromBase64(text: string): Uint8Array<ArrayBuffer> {
  const binary = atob(text);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

/** Collects what is written and stores it whole on `close`, as an OPFS
 *  writable stream commits on close. */
class NativeWritable {
  #parts: BlobPart[] = [];

  constructor(private readonly path: Path) {}

  async write(data: string | BufferSource | Blob): Promise<void> {
    if (
      typeof data === "object" &&
      data !== null &&
      "type" in data &&
      !(data instanceof Blob)
    )
      throw new TypeError("positioned writes are not supported");
    this.#parts.push(data as BlobPart);
  }

  async close(): Promise<void> {
    const bytes = new Uint8Array(await new Blob(this.#parts).arrayBuffer());
    await fs("write", this.path, { data: toBase64(bytes) });
  }

  async abort(): Promise<void> {
    this.#parts = [];
  }
}

class NativeFileHandle {
  readonly kind = "file";

  constructor(
    readonly name: string,
    private readonly path: Path,
  ) {}

  async getFile(): Promise<File> {
    return new File(
      [fromBase64(await fs<string>("read", this.path))],
      this.name,
    );
  }

  async createWritable(): Promise<NativeWritable> {
    return new NativeWritable(this.path);
  }
}

class NativeDirectoryHandle {
  readonly kind = "directory";

  constructor(
    readonly name: string,
    private readonly path: Path,
  ) {}

  async getDirectoryHandle(
    name: string,
    options?: { create?: boolean },
  ): Promise<NativeDirectoryHandle> {
    const path = [...this.path, name];
    await fs("dir", path, { create: !!options?.create });
    return new NativeDirectoryHandle(name, path);
  }

  async getFileHandle(
    name: string,
    options?: { create?: boolean },
  ): Promise<NativeFileHandle> {
    const path = [...this.path, name];
    await fs("file", path, { create: !!options?.create });
    return new NativeFileHandle(name, path);
  }

  async removeEntry(
    name: string,
    options?: { recursive?: boolean },
  ): Promise<void> {
    await fs("remove", [...this.path, name], {
      recursive: !!options?.recursive,
    });
  }

  async *entries(): AsyncGenerator<
    [string, NativeDirectoryHandle | NativeFileHandle]
  > {
    const listed = await fs<{ name: string; kind: string }[]>(
      "list",
      this.path,
    );
    for (const { name, kind } of listed) {
      const path = [...this.path, name];
      yield [
        name,
        kind === "directory"
          ? new NativeDirectoryHandle(name, path)
          : new NativeFileHandle(name, path),
      ];
    }
  }

  async *keys(): AsyncGenerator<string> {
    for await (const [name] of this.entries()) yield name;
  }

  async *values(): AsyncGenerator<NativeDirectoryHandle | NativeFileHandle> {
    for await (const [, handle] of this.entries()) yield handle;
  }

  [Symbol.asyncIterator]() {
    return this.entries();
  }
}

/** The root of the app's file storage, in place of
 *  `navigator.storage.getDirectory()`. */
export function nativeFileRoot(): FileSystemDirectoryHandle {
  return new NativeDirectoryHandle(
    "",
    [],
  ) as unknown as FileSystemDirectoryHandle;
}

/** The folder on disk the files are kept in. */
export function nativeFileLocation(): Promise<string> {
  return nativeRequest<string>("/fs", { op: "root" });
}
