import { SUMO } from "../constants";

/** The places a constituent's text can come from -- also the string the
 *  worker/localStorage/upstream-fetch code branches on, so every `Origin`
 *  subclass carries the matching literal as `kind`. `project` is the desktop
 *  app's: a file of the KB its config.xml names, on disk. */
export type OriginKind = "sumo" | "file" | "url" | "project";

/** The persisted shape of an `Origin` (see `serializeOrigin` / `parseOrigin`). */
export type OriginJson =
  | {
      kind: "sumo";
      service?: "github" | "gitlab";
      server?: string;
      owner: string;
      repo: string;
      branch: string;
    }
  | { kind: "file" }
  | { kind: "url"; url: string }
  | { kind: "project" };

export abstract class Origin {
  abstract readonly kind: OriginKind;
}

/** A file tracked in a git-hosted repository (GitHub or GitLab.com). The
 *  upstream `ontologyportal/sumo` repo is the default; its files are named by
 *  bare repo path, another repo's files by `owner/repo/path`. */
export class GitOrigin extends Origin {
  readonly kind = "sumo" as const;
  service: "github" | "gitlab";
  owner: string;
  repo: string;
  branch: string;
  server?: string;

  constructor(
    service: "github" | "gitlab",
    owner: string,
    repo: string,
    branch: string,
    server?: string,
  ) {
    super();
    this.service = service;
    this.owner = owner;
    this.repo = repo;
    this.branch = branch;
    if (service === "gitlab")
      this.server = server ? new URL(server).origin : "https://gitlab.com";
  }

  static default(): GitOrigin {
    return new GitOrigin("github", SUMO.owner, SUMO.repo, SUMO.branch);
  }

  /** `github:owner/repo@branch` -- the library's repo key. */
  get id(): string {
    return `${this.service}:${this.server && this.server !== "https://gitlab.com" ? this.server + "/" : ""}${this.owner}/${this.repo}@${this.branch}`;
  }

  get isDefault(): boolean {
    return (
      this.service === "github" &&
      this.owner === SUMO.owner &&
      this.repo === SUMO.repo &&
      this.branch === SUMO.branch
    );
  }

  get label(): string {
    return `${this.service === "gitlab" ? `GitLab${this.server && this.server !== "https://gitlab.com" ? " (" + this.server + ")" : ""}: ` : ""}${this.owner}/${this.repo}@${this.branch}`;
  }

  /** `path`'s raw URL at `ref` (a commit SHA), or at the branch tip. */
  rawUrl(path: string, ref: string = this.branch): string {
    if (this.service === "gitlab")
      return `${this.server}/${this.owner}/${this.repo}/-/raw/${encodeURIComponent(ref)}/${path.split("/").map(encodeURIComponent).join("/")}`;
    return `https://raw.githubusercontent.com/${this.owner}/${this.repo}/${ref}/${path}`;
  }

  /** The KB name of a repo path: bare for the default repo, prefixed with
   *  `owner/repo/` for any other so names never collide across repos. */
  nameFor(path: string): string {
    return this.isDefault
      ? path
      : `${this.service === "gitlab" ? `gitlab/${this.server && this.server !== "https://gitlab.com" ? encodeURIComponent(this.server) + "/" : ""}` : ""}${this.owner}/${this.repo}/${path}`;
  }

  /** Inverse of `nameFor`. */
  pathOf(name: string): string {
    const prefix = `${this.service === "gitlab" ? `gitlab/${this.server && this.server !== "https://gitlab.com" ? encodeURIComponent(this.server) + "/" : ""}` : ""}${this.owner}/${this.repo}/`;
    return !this.isDefault && name.startsWith(prefix)
      ? name.slice(prefix.length)
      : name;
  }
}

/** An OPFS-backed local upload. */
export class LocalOrigin extends Origin {
  readonly kind = "file" as const;
  added: Date;

  constructor(date?: Date) {
    super();
    this.added = date || new Date();
  }
}

/** An arbitrary URL. An empty `url` means the constituent's name is the
 *  URL (how URL constituents were named before the library existed). */
export class RemoteOrigin extends Origin {
  readonly kind = "url" as const;
  url: string;
  accessed: Date;

  constructor(url = "", date?: Date) {
    super();
    this.url = url;
    this.accessed = date || new Date();
  }
}

/** A file of the desktop app's project KB (services/project.ts), named by
 *  its path below the config's `kbDir`. Never persisted: config.xml says
 *  what the project holds. */
export class ProjectOrigin extends Origin {
  readonly kind = "project" as const;
}

/** The inverse of `.kind` -- reconstruct a fresh `Origin` instance from the
 *  discriminant alone (what the saved-tests list carries). */
export function originForKind(kind: OriginKind): Origin {
  switch (kind) {
    case "sumo":
      return GitOrigin.default();
    case "file":
      return new LocalOrigin();
    case "url":
      return new RemoteOrigin();
    case "project":
      return new ProjectOrigin();
  }
}

export function serializeOrigin(o: Origin): OriginJson {
  switch (o.kind) {
    case "sumo": {
      const g = o as GitOrigin;
      return {
        kind: "sumo",
        ...(g.service === "gitlab"
          ? {
              service: "gitlab" as const,
              ...(g.server && g.server !== "https://gitlab.com"
                ? { server: g.server }
                : {}),
            }
          : {}),
        owner: g.owner,
        repo: g.repo,
        branch: g.branch,
      };
    }
    case "file":
      return { kind: "file" };
    case "url":
      return { kind: "url", url: (o as RemoteOrigin).url };
    case "project":
      return { kind: "project" };
  }
}

/** A persisted `{ name, origin }` row as it comes back out of localStorage:
 *  the name is the only field worth trusting, since `parseOrigin` already
 *  tolerates every historical `origin` shape (including a missing one). */
export interface PersistedRow {
  name: string;
  origin?: OriginJson | OriginKind | null;
}

/** Whether an untrusted localStorage entry is a usable {@link PersistedRow}. */
export function isPersistedRow(v: unknown): v is PersistedRow {
  return (
    typeof v === "object" &&
    v !== null &&
    typeof (v as { name?: unknown }).name === "string"
  );
}

/** Rebuild an `Origin` from its persisted form. A bare kind string is the
 *  pre-library saved format and maps to `originForKind`; a `url` origin
 *  without a URL takes `name` as the URL. */
export function parseOrigin(
  json: OriginJson | OriginKind | null | undefined,
  name = "",
): Origin {
  if (typeof json === "string") {
    const o = originForKind(json);
    if (o.kind === "url") (o as RemoteOrigin).url = name;
    return o;
  }
  switch (json?.kind) {
    case "sumo":
      return new GitOrigin(
        json.service === "gitlab" ? "gitlab" : "github",
        json.owner || SUMO.owner,
        json.repo || SUMO.repo,
        json.branch || SUMO.branch,
        json.server,
      );
    case "url":
      return new RemoteOrigin(json.url || name);
    case "file":
      return new LocalOrigin();
    case "project":
      return new ProjectOrigin();
    default:
      return GitOrigin.default();
  }
}

/** The library tables' Source column text: `GitHub` for the upstream repo,
 *  `owner/repo@branch` for any other, `Local`, or `URL`. */
export function sourceLabel(o: Origin): string {
  switch (o.kind) {
    case "sumo":
      return (o as GitOrigin).isDefault ? "GitHub" : (o as GitOrigin).label;
    case "file":
      return "Local";
    case "url":
      return "URL";
    case "project":
      return "Project";
  }
}

/** A short stable identity for an origin, independent of any file: the git
 *  id for repos, `file` for local uploads, `url:<url>` for URLs. Used with a
 *  name to fingerprint the loaded constituent set. */
export function originId(json: OriginJson | Origin): string {
  switch (json.kind) {
    case "sumo": {
      const g = json as {
        service?: string;
        server?: string;
        owner: string;
        repo: string;
        branch: string;
      };
      return `${g.service === "gitlab" ? "gitlab" : "github"}:${g.service === "gitlab" && g.server && g.server !== "https://gitlab.com" ? g.server + "/" : ""}${g.owner}/${g.repo}@${g.branch}`;
    }
    case "file":
      return "file";
    case "url":
      return `url:${(json as { url: string }).url}`;
    case "project":
      return "project";
  }
}
