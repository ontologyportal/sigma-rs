/**
 * Values shared by more than one module and owned by none of them: the upstream
 * repository coordinates, the localStorage keys, and the tab groups the router
 * and the post-processing window both reason about.
 *
 * This module imports nothing, so it is always evaluated first and can be
 * imported from anywhere without introducing a cycle.
 */

export const SUMO = {
  owner: "ontologyportal",
  repo: "sumo",
  branch: "master",
  ref: "HEAD",
};
export const MERGE = "Merge.kif"; // the foundational ontology, loaded on startup
export const MIDLEVEL = "Mid-level-ontology.kif"; // also loaded on startup

export const rawUrl = (path: string) =>
  `https://raw.githubusercontent.com/${SUMO.owner}/${SUMO.repo}/${SUMO.ref}/${path}`;

/** The WordNet-SUMO mapping directory -- same repo/ref as MERGE/MIDLEVEL
 *  above, so `rawUrl(\`${WORDNET_DIR}/<name>\`)` resolves the same way the
 *  main KIF constituents do (see wordnet.ts). */
export const WORDNET_DIR = "WordNetMappings";

/** This app's own repository — the bug-report link's target. */
export const APP_REPO = { owner: "ontologyportal", repo: "sigma-rs" };

declare const __AUDIT_ENGINE__: { commit: string; fingerprint: string } | null;
/** Source identity of the bundled WASM, absent for legacy engine builds. */
export const AUDIT_ENGINE = __AUDIT_ENGINE__;

declare const __PROVER_BUILDS__: Record<string, string | null>;
/** SHA-256 identities of the external prover binaries shipped with this build. */
export const PROVER_BUILDS = __PROVER_BUILDS__;

export const SUMO_FILE_SETTING = "sumoFiles";
/** The constituent library: registered repos + local/URL entries. */
export const LIBRARY_KEY = "sumoLibrary";
export const EDITS_KEY = "sumoBrowserEdits";
export const THEME_KEY = "sumoBrowserTheme";
export const LAYOUT_KEY = "sumoBrowserLayout";
/** The IDE layout's pane arrangement (a dockview `toJSON()` snapshot). */
export const IDE_LAYOUT_KEY = "sumoBrowserIdeLayout";
/** The chat layout's conversations (stores/chat.ts). */
export const CHAT_KEY = "sumoBrowserChats";
/** Statements set aside for terms without articles (stores/wanted.ts). */
export const WANTED_KEY = "sumoBrowserWantedTerms";
/** The encyclopedia layout's English / SUO-KIF switch. */
export const PEDIA_LANGUAGE_KEY = "sumoBrowserPediaLanguage";
export const SEEN_VERSION_KEY = "sumoBrowserSeenVersion";
/** The signed-in GitHub avatar as `{ url, data }` (a data URL), so the header
 *  shows it without the network. */
export const AVATAR_KEY = "sumoBrowserAvatar";
/** The `file` query value of the Edit tab's last-opened file, reopened when
 *  the tab is entered without one; absent means a new file. */
export const EDIT_LAST_FILE_KEY = "sumoBrowserEditLastFile";
/** Prover profiles (Ask/Tell + Audit), backend and Vampire args. */
export const PROVER_SETTINGS_KEY = "sumoProverSettings";
/** Ask/Tell's run history (see `useAskHistoryStore`). */
export const ASK_HISTORY_KEY = "sumoAskHistory";
/** The Inference Tests tab's run history. */
export const TEST_HISTORY_KEY = "sumoTestHistory";
/** Persisted on/off for the WordNet synonym-search lexicon -- absent or
 *  anything but the literal string `'false'` means enabled (see state.ts). */
export const WORDNET_ENABLED_KEY = "sumoBrowserWordNetEnabled";
/** The Translate tab's CELT options (speaker, addressee, parrot, ...). */
export const CELT_OPTIONS_KEY = "sumoBrowserCeltOptions";
/** Per-source update preference (auto-update/auto-check/no-check), keyed by
 *  origin id -- see `useKBStore.updatePrefs`. */
export const UPDATE_PREFS_KEY = "sumoBrowserUpdatePrefs";
/** The upstream commit (git sources) or content hash (URL sources) last
 *  seen for each source, checked against on the next update pass -- see
 *  `useKBStore.updateBaselines`. */
export const UPDATE_BASELINES_KEY = "sumoBrowserUpdateBaselines";
/** How the desktop app updates itself (auto-update/auto-check/no-check) --
 *  see `useAppUpdateStore`. */
export const APP_UPDATE_PREF_KEY = "sumoBrowserAppUpdatePref";
/** Where recorded contradictions are watched for: GitHub issue trackers,
 *  report URLs and one-shot uploads -- see `useContradictionsStore`. */
export const CONTRADICTION_SOURCES_KEY = "sumoBrowserContradictionSources";
/** Per-contradiction-source update preference, keyed by source id. */
export const CONTRADICTION_PREFS_KEY = "sumoBrowserContradictionPrefs";
/** The last report hash (URL sources) or newest issue number (GitHub
 *  sources) imported from each contradiction source. */
export const CONTRADICTION_BASELINES_KEY = "sumoBrowserContradictionBaselines";

/** Tabs that need the KB axiomatized; greyed while a promote is in flight. */
export const PROMOTE_TABS: readonly TabName[] = [
  "diagnostics",
  "prover",
  "problems",
  "audit",
];

export const AVAILABLE_LAYOUTS = <const>[
  "comfortable",
  "classic",
  "ide",
  "chat",
  "pedia",
];
/** Below this width, "classic" mode's multi-column Row/Col grids (Row
 *  defaults to `wrap: "nowrap"`) and the "ide" layout's side-by-side panes
 *  no longer have room to render usably, so the shell store forces
 *  "comfortable" regardless of the saved preference
 *  (see `useShellStore.effectiveLayout`). Same breakpoint TabNav already
 *  treats as "phone width" for its own tier switch, so the app agrees on
 *  one definition of "narrow". */
export const NARROW_LAYOUT_QUERY = "(max-width: 1000px)";
/** The layouts a narrow viewport replaces with "comfortable". */
export const WIDE_LAYOUTS: readonly string[] = ["classic", "ide"];

export const BASE = import.meta.env.BASE_URL;

/** The desktop app's build (`vite build --mode desktop`): the engine runs
 *  natively behind the worker, so the browser-only machinery around the wasm
 *  engine -- the Vampire/E wasm workers, the snapshot cache in browser
 *  storage, the offline asset cache -- stays off. */
export const NATIVE_ENGINE = import.meta.env.MODE === "desktop";

export const TABS = [
  "browse",
  "visualize",
  "translate",
  "kb",
  "problems",
  "diagnostics",
  "prover",
  "audit",
  "edit",
  "wordnet",
] as const;
export type TabName = (typeof TABS)[number];

/** The tab navigation, grouped by activity: `[routeName, label]` pairs.
 *  The IDE layout reuses it: Develop's Edit tab is the centered editor,
 *  Manage opens as a dialog, every other tab is a pane view. */
export const TAB_GROUPS: {
  label: string;
  tabs: readonly (readonly [TabName, string])[];
}[] = [
  {
    label: "Explore",
    tabs: [
      ["browse", "Browse"],
      ["visualize", "Visualize"],
      ["translate", "Translate"],
    ],
  },
  {
    label: "Reason",
    tabs: [
      ["prover", "Ask/Tell"],
      ["audit", "Audit"],
    ],
  },
  {
    label: "Develop",
    tabs: [
      ["edit", "Edit"],
      ["wordnet", "WordNet"],
      ["diagnostics", "Diagnostics"],
    ],
  },
  {
    label: "Manage",
    tabs: [
      ["kb", "Knowledge base"],
      ["problems", "Inference Tests"],
    ],
  },
];
