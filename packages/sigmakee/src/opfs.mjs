/**
 * A store directory over the browser's origin-private file system, for
 * `Session.openStoreDir`.
 *
 * The engine creates, reads and removes files synchronously, but OPFS can
 * only create a file or open a synchronous handle asynchronously.  This
 * module therefore keeps a pool of files whose handles are opened ahead of
 * time.  A pooled file starts with a small header holding the name the
 * engine knows it by; creating a file claims a free one and writes that
 * name, and removing a file clears it.  Everything the engine calls is then
 * synchronous.  `reserve` tops the pool up between saves.
 *
 * Synchronous access handles exist only in dedicated workers, and a
 * directory can be opened by one worker at a time.
 */

/** Bytes at the start of each pooled file: a two-byte name length, then the name. */
const HEADER_BYTES = 256;
const FILE_PREFIX = "slot-";

/**
 * Open `directory` as a store directory, creating pooled files up to
 * `capacity`.
 *
 * @param {FileSystemDirectoryHandle} directory
 * @param {{ capacity?: number }} [options] Pooled files to keep; the store
 *   needs one per live file plus a few spare for each save.
 * @returns {Promise<import("./opfs").OpfsStoreDir>}
 */
export async function opfsStoreDir(directory, { capacity = 24 } = {}) {
  /**
   * `removals` counts the files removed from a pooled file, so a handle to
   * one of them is told apart from a handle to the file that reuses it.
   * @type {{ handle: any, name: string | null, size: number, removals: number }[]}
   */
  const slots = [];
  /**
   * The engine's numbers for the files it has created or opened.
   * @type {Map<number, { index: number, removals: number }>}
   */
  const handles = new Map();
  let nextHandle = 1;
  /** @type {Map<string, number>} */
  const byName = new Map();
  /** @type {number[]} */
  const free = [];
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  const header = new Uint8Array(HEADER_BYTES);

  const writeHeader = (slot, name) => {
    header.fill(0);
    const bytes = encoder.encode(name ?? "");
    if (bytes.length > HEADER_BYTES - 2)
      throw new Error(`file name too long: ${name}`);
    header[0] = bytes.length & 0xff;
    header[1] = bytes.length >> 8;
    header.set(bytes, 2);
    slot.handle.write(header, { at: 0 });
  };

  const adopt = async (entryName, create) => {
    const file = await directory.getFileHandle(entryName, { create });
    const handle = await file.createSyncAccessHandle();
    const slot = { handle, name: null, size: 0, removals: 0 };
    try {
      if (handle.getSize() >= HEADER_BYTES) {
        handle.read(header, { at: 0 });
        const length = header[0] | (header[1] << 8);
        if (length > 0 && length <= HEADER_BYTES - 2) {
          slot.name = decoder.decode(header.subarray(2, 2 + length));
          slot.size = handle.getSize() - HEADER_BYTES;
        }
      }
      if (slot.name === null) {
        handle.truncate(0);
        writeHeader(slot, null);
      }
    } catch (e) {
      handle.close();
      throw e;
    }
    const index = slots.push(slot) - 1;
    if (slot.name === null) free.push(index);
    else byName.set(slot.name, index);
  };

  const existing = [];
  for await (const [entryName, entry] of directory.entries()) {
    if (entry.kind === "file" && entryName.startsWith(FILE_PREFIX))
      existing.push(entryName);
  }
  existing.sort();
  let created = existing.reduce(
    (most, n) => Math.max(most, Number(n.slice(FILE_PREFIX.length)) + 1),
    0,
  );

  const reserve = async (spare) => {
    while (free.length < spare)
      await adopt(`${FILE_PREFIX}${String(created++).padStart(6, "0")}`, true);
  };
  try {
    for (const entryName of existing) await adopt(entryName, false);
    await reserve(Math.max(4, capacity - byName.size));
  } catch (e) {
    // A handle left open would keep its file locked for this worker too.
    for (const slot of slots) slot.handle.close();
    throw e;
  }

  const handleFor = (index) => {
    handles.set(nextHandle, { index, removals: slots[index].removals });
    return nextHandle++;
  };
  const slotOf = (file) => {
    const held = handles.get(file);
    const slot = held && slots[held.index];
    if (!slot || slot.name === null || slot.removals !== held.removals)
      throw new Error(`NotFound: no open file ${file}`);
    return slot;
  };
  const readSlot = (slot, buffer, at) => {
    const got = slot.handle.read(buffer, { at: HEADER_BYTES + at });
    if (got !== buffer.length)
      throw new Error(
        `read ${got} of ${buffer.length} bytes from ${slot.name}`,
      );
  };

  const dir = {
    list: () => [...byName.keys()],
    create(name) {
      let index = byName.get(name);
      if (index === undefined) {
        index = free.pop();
        if (index === undefined) {
          throw new Error(
            "the store directory has no spare file; call reserve() before saving",
          );
        }
        byName.set(name, index);
      }
      const slot = slots[index];
      slot.name = name;
      slot.size = 0;
      writeHeader(slot, name);
      slot.handle.truncate(HEADER_BYTES);
      return handleFor(index);
    },
    open(name) {
      const index = byName.get(name);
      if (index === undefined) throw new Error(`NotFound: no file ${name}`);
      return handleFor(index);
    },
    remove(name) {
      const index = byName.get(name);
      if (index === undefined) return;
      const slot = slots[index];
      writeHeader(slot, null);
      slot.handle.truncate(HEADER_BYTES);
      slot.handle.flush();
      slot.name = null;
      slot.size = 0;
      slot.removals++;
      byName.delete(name);
      free.push(index);
    },
    append(file, bytes) {
      const slot = slotOf(file);
      const wrote = slot.handle.write(bytes, { at: HEADER_BYTES + slot.size });
      if (wrote !== bytes.length)
        throw new Error(
          `wrote ${wrote} of ${bytes.length} bytes to ${slot.name}`,
        );
      slot.size += wrote;
    },
    sync: (file) => slotOf(file).handle.flush(),
    size: (file) => slotOf(file).size,
    read: (file, buffer, at) => readSlot(slotOf(file), buffer, at),
    close: (file) => handles.delete(file),
  };

  return {
    dir,
    reserve,
    /** Live files and their sizes, for export. */
    files: () =>
      [...byName].map(([name, index]) => ({ name, size: slots[index].size })),
    /** Bytes `[at, at + buffer.length)` of the live file called `name`. */
    readFile(name, buffer, at) {
      const index = byName.get(name);
      if (index === undefined) throw new Error(`NotFound: no file ${name}`);
      readSlot(slots[index], buffer, at);
    },
    close() {
      for (const slot of slots) slot.handle.close();
      slots.length = 0;
      handles.clear();
      byName.clear();
      free.length = 0;
    },
  };
}

/**
 * Remove every pooled file from `directory`, deleting the store kept in it.
 * No store directory may be open on it.
 * @param {FileSystemDirectoryHandle} directory
 */
export async function removeOpfsStore(directory) {
  const names = [];
  for await (const [entryName, entry] of directory.entries()) {
    if (entry.kind === "file" && entryName.startsWith(FILE_PREFIX))
      names.push(entryName);
  }
  for (const name of names) await directory.removeEntry(name);
}
