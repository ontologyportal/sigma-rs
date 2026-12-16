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
  /** Chosen by the user, rather than found where the CLI looks. */
  chosen: boolean;
  /** No choice made yet: the app asks before loading a KB. */
  firstRun: boolean;
  kb: string | null;
  kbDir: string | null;
}

/** What choosing a config.xml would load (the `inspect` request). */
export interface ProjectCandidate {
  /** The config.xml, or where a new one would be made. */
  config: string;
  exists: boolean;
  kb: string | null;
  kbDir: string | null;
  kbDirExists: boolean;
  /** The KB's files, by name. */
  files: string[];
  /** Those of `files` not on disk. */
  missing: string[];
}

/** A config.xml and, when it should move, its KB folder. */
export interface ProjectChoice {
  config?: string;
  kbDir?: string;
}

/** A config.xml preference the KB Manager settings edit: its entry in
 *  the SDK's option table (`KBManager::options`) and its value. */
export interface ProjectOption {
  field: string;
  /** Its name: the long flag, for one the `sumo` command takes. */
  name: string;
  /** Whether the `sumo` command takes it as a flag (`--name`). */
  flag: boolean;
  /** The environment variable the `sumo` command reads it from. */
  env: string | null;
  help: string;
  kind: "bool" | "int" | "float" | "str" | "path" | "list" | "json";
  /** As config.xml has it; a list is its tokens. */
  value: unknown;
  /** Whether it may be unset (null), leaving the choice to `sumo`. */
  nullable: boolean;
  /** What a path names. */
  pick: "file" | "folder" | null;
  /** Whether the app reads it, rather than only the `sumo` command. */
  app: boolean;
  /** Where the prover the option names was found. */
  found: string | null;
  /** Why it was not. */
  problem: string | null;
}

/** The KB Manager settings, and the project they leave. */
export interface ProjectOptions {
  options: ProjectOption[];
  info: ProjectInfo;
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
  tests?: Record<string, string> | null;
  settings: ProjectSettings | null;
  git: GitState | null;
}

const project = <T>(op: string, extra: object = {}) =>
  nativeRequest<T>("/project", { op, ...extra });

export const projectInfo = () => project<ProjectInfo>("info");

export const openProject = () => project<OpenedProject>("open");

/** Each opened file's content hash on disk (null when unreadable). */
export const projectStatus = () =>
  project<{
    files: Record<string, string | null>;
    git: GitState | null;
    tests?: Record<string, string> | null;
  }>("status");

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

/** config.xml's preferences that no other setting shows. */
export const projectOptions = () => project<ProjectOptions>("options");

/** Set preferences (by option field), writing config.xml if one changed;
 *  the external provers it names run from then on. */
export const setProjectOptions = (set: Record<string, unknown>) =>
  project<ProjectOptions>("options", { set });

/** What `choice` would load; by default the config.xml the CLI finds. */
export const inspectProject = (choice: ProjectChoice = {}) =>
  project<ProjectCandidate>("inspect", choice);

/** Ask the user for a config.xml, a folder or a file, starting near
 *  `from`; null when they cancel. */
export const pickPath = (
  what: "config" | "folder" | "file",
  from?: string | null,
) => project<string | null>("pick", { what, from: from ?? undefined });

/** Use `choice` from now on, writing a moved kbDir into its config.xml (or
 *  making one for the KB folder where there is none). */
export const chooseProject = (choice: ProjectChoice) =>
  project<ProjectInfo>("choose", choice);

/** Use no project: the KB is the app's own, as in the browser. */
export const chooseNoProject = () =>
  project<ProjectInfo>("choose", { none: true });

/** Undo the choice: the next start asks again. */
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
