/**
 * The desktop app's own updates (crates/desktop/src/updater.rs): the newest
 * release, found, downloaded and verified natively. Desktop builds only --
 * Tauri's updater has no mobile support.
 */

import { NATIVE_ENGINE } from "../constants";
import { ANDROID, nativeRequest } from "./native";

/** Whether this build can update itself (the desktop apps). */
export const APP_UPDATES = NATIVE_ENGINE && !ANDROID;

/** A newer release. */
export interface AppUpdate {
  version: string;
  notes: string | null;
  /** When it was published (RFC 3339). */
  date: string | null;
}

export interface AppUpdateStatus {
  /** This build's version. */
  version: string;
  /** Why this build cannot update itself, when it cannot. */
  unavailable: string | null;
  /** The newer release found, if any. */
  update: AppUpdate | null;
  downloading: boolean;
  /** Bytes downloaded so far, of `total` (when the server says). */
  downloaded: number;
  total: number | null;
  /** Downloaded and verified: installed on request, or when the app quits. */
  ready: boolean;
}

const update = <T>(op: string) => nativeRequest<T>("/update", { op });

export const appUpdateStatus = () => update<AppUpdateStatus>("status");

/** Look for a newer release. */
export const checkAppUpdate = () => update<AppUpdateStatus>("check");

/** Download the update found and verify it; resolves once it is done (at
 *  once when a download is already under way). */
export const downloadAppUpdate = () => update<AppUpdateStatus>("download");

/** Install the download and restart the app, which does not answer. */
export const installAppUpdate = () => update<null>("install");
