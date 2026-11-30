/**
 * The desktop app's KB project (crates/desktop/src/project.rs): config.xml,
 * found, read and written as the CLI does, and the KB's files on disk.
 * Desktop builds only -- the mobile apps have no config.xml.
 */

import { NATIVE_ENGINE } from "../constants";
import { ANDROID, nativeRequest } from "./native";

/** Whether this build has a project (the desktop apps). */
export const PROJECTS = NATIVE_ENGINE && !ANDROID;

/** Where config.xml is and which KB it selects. */
export interface ProjectInfo {
  /** The config.xml in use, or where one would be created. */
  config: string | null;
  exists: boolean;
  /** Chosen in Settings, rather than found where the CLI looks. */
  chosen: boolean;
  kb: string | null;
  kbDir: string | null;
}

/** A file's git blob in `HEAD` and on the branch's upstream. */
export interface FileGit {
  head: string | null;
  upstream: string | null;
}

export interface GitState {
  branch: string | null;
  /** The upstream branch, e.g. `origin/master`. */
  upstream: string | null;
  files: Record<string, FileGit>;
}

/** config.xml's settings, in the UI's terms. */
export interface ProjectSettings {
  backend: "native" | "vampire" | "e";
  language: string;
  /** The native prover section, in the engine's wire shape. */
  native: Record<string, unknown>;
}

export interface ProjectFile {
  name: string;
  text: string | null;
  /** The git blob id of the file's contents. */
  sha: string | null;
  error: string | null;
}

export interface OpenedProject {
  info: ProjectInfo;
  files: ProjectFile[];
  settings: ProjectSettings | null;
  git: GitState | null;
}

const project = <T>(op: string, extra: object = {}) =>
  nativeRequest<T>("/project", { op, ...extra });

export const projectInfo = () => project<ProjectInfo>("info");

export const openProject = () => project<OpenedProject>("open");

/** Each opened file's content hash on disk (null when unreadable). */
export const projectStatus = () =>
  project<{ files: Record<string, string | null>; git: GitState | null }>(
    "status",
  );

export const readProjectFile = (name: string) =>
  project<{ text: string; sha: string | null }>("read", { name });

/** Write a KB file; resolves to its new content hash. */
export const saveProjectFile = (name: string, text: string) =>
  project<string | null>("save", { name, text });

/** A file as last committed (or on the upstream branch); null if absent. */
export const projectVersion = (name: string, upstream: boolean) =>
  project<string | null>("version", {
    name,
    at: upstream ? "upstream" : "head",
  });

/** Drop files from the KB in config.xml; resolves to how many were its own
 *  constituents (a folder constituent's files are not). */
export const removeFromProject = (names: string[]) =>
  project<number>("remove", { names });

export const changeProjectSettings = (patch: {
  backend?: string;
  language?: string;
  native?: Record<string, unknown>;
}) => project<null>("settings", patch);

/** Ask for a project folder; null when the user cancels. */
export const chooseProject = () => project<ProjectInfo | null>("choose");

/** Go back to the config.xml the CLI's lookup finds. */
export const forgetProject = () => project<ProjectInfo>("forget");

/** The bundled `sumo` command-line tool (crates/desktop/src/cli_tool.rs). */
export interface CliStatus {
  /** The tool inside the app; null in a build without it. */
  bundled: string | null;
  /** `$SIGMA_HOME`, else `~/.sigmakee`. */
  home: string;
  /** `sumo` in `<home>/bin`, when there is one. */
  installed: string | null;
  /** Whether `<home>/KBs/config.xml` exists. */
  config: boolean;
}

const cli = <T>(op: string) => nativeRequest<T>("/cli", { op });

export const cliStatus = () => cli<CliStatus>("status");

/** Install the bundled `sumo` as install.sh would: the binary in
 *  `<home>/bin`, SIGMA_HOME and PATH for new shells, a starter config.xml
 *  declaring the SUMO KB. Resolves to what it did, step by step. */
export const installCli = () =>
  cli<{ log: string[]; status: CliStatus }>("install");
