// The sigma worker's RPC surface: one handler per `cmd`, each taking the
// single `args` object the page posts and returning the result it posts back.
//
// Split out of sigma.worker.ts so the page can import `Handlers` type-only
// (services/sigma.ts derives `call`'s cmd/args/result types from it) without
// pulling the worker entry -- and its `self`/WebWorker globals -- into the
// page's DOM-lib program. Nothing here may touch `self`, `document` or
// `window`: this file is compiled by both tsconfigs.

import {
  init,
  Session,
  Config,
  Backend,
  parseTest,
  parseTptpTest,
  sumoSymbols,
} from "sigmakee/sdk";
import type {
  AskResult,
  AuditFinding,
  AuditFocus,
  AuditRequest,
  AuditResult,
  CeltOptions,
  CeltTranslation,
  Diagnostic,
  ImportOutcome,
  FileStats,
  KbStats,
  ManPage,
  ParsedTest,
  SearchHit,
  SelectionParams,
  StrategyPreset,
  TaxConstraint,
  SumoSymbols,
  WordNetDiagnostics,
  WordNetFiles,
  WordNetSense,
  WordNetMappingKind,
  Capped,
} from "sigmakee/sdk";
import {
  opfsStoreDir,
  removeOpfsStore,
  type OpfsStoreDir,
} from "sigmakee/opfs";
import { WasmLsp } from "sigmakee";
import { NATIVE_ENGINE } from "../constants";
import { verifyReportSources, type ReportFile } from "../utils/auditReplay";
import { AuditRecheckTracker, type RecheckTarget } from "../utils/auditReplay";

// Not imported from prover-config.ts: that file is DOM code (this worker has
// no `document`/`window`), and even a type-only import pulls the whole file
// into this program's compilation graph under the worker's lib settings.
// Duplicated to match the wire shape postMessage actually carries -- worker
// and page are separate runtimes, never sharing memory.
export interface ProverConfig {
  minLang?: "fof" | "tff" | "thf";
  timeLimitSecs?: number;
  maxSteps?: number;
  maxLits?: number;
  forwardClose?: boolean;
  wantProof?: boolean;
  profile?: boolean;
  selectionTolerancePct?: number;
  /** Partial SineParams (snake_case), over the engine defaults. */
  selection?: Partial<SelectionParams>;
  /** Partial native Strategy (snake_case), over the default strategy. */
  strategy?: Record<string, unknown>;
  backend?: "native" | "vampire" | "e";
  vampireArgs?: string;
  selectionBudget?: number;
  auditAxfilter?: boolean;
  auditSubsetLimit?: number;
  selectionTimeLimitSecs?: number;
}

let session: Session | null = null;
// The OPFS directory the session's KB lives in, once `openStore` has opened
// it. The browser grants one open handle per file, so the pool of handles is
// kept for the worker's lifetime and handed to each session that replaces the
// last.
let store: OpfsStoreDir | null = null;
let storeFolder: FileSystemDirectoryHandle | null = null;
// In the native apps the engine keeps the store itself, among the app's
// files: its path there (`dir/name`), once `openStore` has named it.
let nativeStore: string | null = null;

/** What the native engine takes in place of an OPFS store handle: the
 *  store's path among the app's files, and whether to empty it first
 *  (crates/desktop/src/engine.rs). */
function nativeStoreDir(
  reset: boolean,
): Parameters<Session["openStoreDir"]>[0] {
  return { path: nativeStore, reset } as unknown as Parameters<
    Session["openStoreDir"]
  >[0];
}

// Files a save may need beyond those the store already holds: its new run,
// its blobs, and the output of a merge.
const SPARE_STORE_FILES = 8;

/**
 * Delete the store's contents and reopen its (now empty) directory. If that
 * fails the worker is left with no store, so the next `openStore` opens the
 * directory afresh instead of handing out closed handles.
 */
async function emptyStore(): Promise<void> {
  if (!store || !storeFolder) return;
  const closing = store;
  store = null;
  closing.close();
  await removeOpfsStore(storeFolder);
  store = await opfsStoreDir(storeFolder);
}
// Language-server facade over the SAME knowledge base as `session` (the
// shared-KB seam: `new WasmLsp(active().kb)` clones the KB Arc). Lazily
// (re)built by the `lsp` handler, dropped whenever the session is replaced.
let wasmLsp: WasmLsp | null = null;
let recheck: {
  tracker: AuditRecheckTracker;
  config: ProverConfig;
  limit: number;
} | null = null;
let recheckRevision = 0;

function recheckState() {
  if (!recheck)
    return {
      available: false,
      reason: "Load and replay a report to enable rechecking.",
      revision: recheckRevision,
    };
  const reason = recheck.tracker.validate(active().kb.auditSources());
  return { available: !reason, reason, revision: recheckRevision };
}

/** The booted session. Every handler but `boot` runs after `boot` has
 *  resolved, so a null here is a page-side ordering bug rather than a
 *  recoverable state -- it surfaces as an RPC rejection either way. */
function active(): Session {
  if (!session) throw new Error("session not booted");
  return session;
}

function newSession(): Session {
  wasmLsp = null;
  return new Session({ backend: Backend.Native, config: makeConfig() });
}

// Build a wasm `Config` from a plain settings object (the Ask/Tell settings
// menu). Only keys actually supplied are applied, so the Rust-side defaults
// stand for anything the UI leaves blank. `wantProof` defaults on — the demo
// always wants the proof/graph/prose.
function makeConfig(o: ProverConfig = {}): Config {
  const cfg = new Config();
  if (o.minLang) cfg.minLang = o.minLang;
  cfg.wantProof = o.wantProof !== undefined ? !!o.wantProof : true;
  if (o.timeLimitSecs != null) cfg.timeLimitSecs = o.timeLimitSecs;
  if (o.maxSteps != null) cfg.maxSteps = o.maxSteps;
  if (o.maxLits != null) cfg.maxLits = o.maxLits;
  if (o.forwardClose != null) cfg.forwardClose = !!o.forwardClose;
  if (o.profile != null) cfg.profile = !!o.profile;
  // 0 means "engine default" (see src/prover-config.ts's CFG_KNOBS) — leave the wasm
  // Config field unset (its own default is `None`, same effect) rather than
  // pass a literal 0% budget. 100 searches the whole KB.
  if (o.selectionTolerancePct)
    cfg.selectionTolerancePct = o.selectionTolerancePct;
  if (o.selection) cfg.selection = o.selection;
  if (o.strategy) cfg.strategy = o.strategy;
  // Vampire (WASM) rides the same Config: the engine's external prover layer
  // drives it through the bridge installed at boot (see external-prover-bridge.ts),
  // with the same time limit and selection budget the native backend reads.
  // The problem text is kept so the page can offer it as a download.
  if (o.backend) cfg.backend = o.backend;
  if (o.vampireArgs != null) cfg.vampireArgs = o.vampireArgs;
  cfg.keepTptp = o.backend === "vampire" || o.backend === "e";
  if (o.selectionBudget != null) cfg.selectionBudget = o.selectionBudget;
  if (o.auditAxfilter != null) cfg.auditAxfilter = o.auditAxfilter;
  if (o.auditSubsetLimit != null) cfg.auditSubsetLimit = o.auditSubsetLimit;
  if (o.selectionTimeLimitSecs != null)
    cfg.selectionTimeLimitSecs = o.selectionTimeLimitSecs;
  return cfg;
}

function reportContext(
  files: ReportFile[] | undefined,
  config: ProverConfig = {},
  problem: unknown,
) {
  if (!files) return undefined;
  let error = "";
  try {
    verifyReportSources(files, active().kb.auditSources(), (name, text) =>
      active().kb.auditDocument(name, text),
    );
  } catch (e) {
    error = e instanceof Error ? e.message : String(e);
  }
  return {
    config,
    problem,
    error,
    defaults: {
      selection: Config.selectionDefaults(),
      presets: Config.strategyPresets(),
    },
  };
}

function prove(
  {
    assertions,
    query,
    config,
    session: sess,
    tptp,
    reportFiles,
  }: {
    assertions?: string;
    query: string;
    config?: ProverConfig;
    session?: string;
    tptp?: boolean;
    reportFiles?: ReportFile[];
  },
  verdictOnly = false,
): { result: AskResult; reportContext?: ReturnType<typeof reportContext> } {
  const settings = makeConfig(config);
  if (verdictOnly) {
    settings.keepTptp = false;
    settings.wantProof = false;
    settings.profile = false;
  }
  active().configure(settings);
  const tag = sess || "user-assertions";
  active().flushSession(tag);
  const context = reportContext(reportFiles, config, {
    command: "prove",
    assertions,
    query,
    session: tag,
    tptp: !!tptp,
  });
  if (assertions && assertions.trim()) {
    const t = active().tell(assertions, tag, !!tptp);
    if (!t.ok)
      throw new Error(
        "assertion parse errors: " + t.errors.slice(0, 3).join("; "),
      );
  }
  return {
    result: active().ask(query, { session: tag, tptp: !!tptp }),
    reportContext: context,
  };
}

export const handlers = {
  /** Parse imported inputs and validate configuration without changing the live session. */
  validateProofSetup({
    files,
    config,
  }: {
    files: ReportFile[];
    config: ProverConfig;
  }): { ok: true } {
    const scratch = new Session({
      backend: Backend.Native,
      config: makeConfig(config),
    });
    for (const file of files) scratch.kb.auditDocument(file.name, file.text);
    return { ok: true };
  },
  async boot(): Promise<{ symbols: SumoSymbols }> {
    await init();
    session = newSession();
    return { symbols: sumoSymbols() };
  },
  // Drop the session and start fresh (the page re-ingests every constituent).
  async newSession(): Promise<{ ok: true }> {
    recheck = null;
    recheckRevision++;
    // The store must be released before it is emptied for the new session.
    if (store || nativeStore) session?.closeStore();
    await emptyStore();
    session = newSession();
    if (store) session.openStoreDir(store.dir);
    else if (nativeStore) session.openStoreDir(nativeStoreDir(true));
    return { ok: true };
  },

  // Ingest one constituent WITHOUT promoting; the page promotes later.
  ingest({ name, text }: { name: string; text: string }): {
    notices: string[];
  } {
    recheck?.tracker.observe(name, text);
    recheckRevision++;
    return { notices: active().kb.ingest(text, name) };
  },

  // Install the WordNet lexicon from already-fetched mapping-file text (the
  // page fetches -- see boot.ts's loadWordNetIntoWorker -- this worker only
  // ever parses/installs). Separate from KIF ingestion, same as the SDK/wasm
  // API this mirrors (`Session::loadWordNet` / `Session::ingest`).
  loadWordNet(files: WordNetFiles): { synsets: number } {
    return { synsets: active().loadWordNet(files) };
  },
  // Drop the currently installed WordNet lexicon, if any -- the Knowledge base tab's WordNet view's
  // disable toggle. A no-op if none was loaded.
  clearWordNet(): { ok: true } {
    active().clearWordNet();
    return { ok: true };
  },
  // Promote a batch of ingested constituents into the axiom base (the deferred,
  // heavier step) in one go, which validates the KB too: the findings come
  // back with it. Already-promoted names are a fast no-op in core.
  promoteAll({ names }: { names: string[] }): { diagnostics: Diagnostic[] } {
    active().promoteAll(names);
    return { diagnostics: active().validate() };
  },

  validate(): { diagnostics: Diagnostic[] } {
    return { diagnostics: active().validate() };
  },

  /**
   * WordNet<->KB diagnostics report over the active session's installed
   * lexicon (see boot.ts's loadWordNetIntoWorker) and current KB. `null`
   * when no lexicon is loaded -- the Diagnostics tab hides its WordNet
   * card in that case rather than showing an empty one.
   */
  wordnetDiagnostics({ limit }: { limit?: number } = {}): {
    diagnostics: WordNetDiagnostics | null;
  } {
    return { diagnostics: active().wordnetDiagnostics(limit ?? 50) };
  },
  /** One page of synsets for the WordNet mapping editor (see
   *  `Session.wordnetSenses`). */
  wordnetSenses({
    query,
    ...opts
  }: {
    query: string;
    byTerm?: boolean;
    kinds?: WordNetMappingKind[];
    pos?: string;
    offset?: number;
    limit?: number;
    exact?: boolean;
  }): { senses: Capped<WordNetSense> } {
    return { senses: active().wordnetSenses(query, opts) };
  },
  stats(): { stats: KbStats } {
    return { stats: active().kb.stats() };
  },

  /** One file's edit-relevant KB footprint (see {@link FileStats}), for the
   *  Edit tab's file-info panel -- `null` when it has no root sentences. */
  fileStats({ file }: { file: string }): { stats: FileStats | null } {
    return { stats: active().kb.fileStats(file) };
  },

  /**
   * Put the session's KB in the OPFS directory `dir/name` (the page's boot
   * cache, see services/kb-cache.ts) and report how many source files it
   * holds. `reset` empties the store first. Sentences are then read from it
   * on demand. Rejects when the directory cannot be opened for writing --
   * OPFS unavailable, or another tab already holds it -- leaving the session
   * in memory only.
   */
  async openStore({
    dir,
    name,
    reset,
  }: {
    dir: string;
    name: string;
    reset: boolean;
  }): Promise<{ files: number }> {
    recheck = null;
    recheckRevision++;
    if (NATIVE_ENGINE) {
      nativeStore = `${dir}/${name}`;
      const s = active();
      s.closeStore();
      s.openStoreDir(nativeStoreDir(reset));
      return { files: s.kb.stats().files };
    }
    if (!store) {
      const root = await navigator.storage.getDirectory();
      const folder = await root.getDirectoryHandle(dir, { create: true });
      storeFolder = await folder.getDirectoryHandle(name, { create: true });
      store = await opfsStoreDir(storeFolder);
    }
    const s = active();
    s.closeStore();
    if (reset) await emptyStore();
    s.openStoreDir(store.dir);
    return { files: s.kb.stats().files };
  },
  /** Write the KB's changes since the last call back to the opened store. */
  async persist(): Promise<{ ok: true }> {
    // The engine creates files synchronously, so they must exist beforehand.
    await store?.reserve(SPARE_STORE_FILES);
    active().persist();
    return { ok: true };
  },

  /**
   * One LSP JSON-RPC message body in, every server->client message it
   * produced out (response first, then notifications) — `WasmLsp` is the
   * transport-free `sumo-lsp` dispatch core sharing this worker's KB, so
   * `didChange` diffs the buffer into the live KB exactly like the old
   * `validateBuffer` lane did, and diagnostics ride back in the same batch.
   */
  lsp({ json }: { json: string }): { out: string[] } {
    if (recheck) {
      const message = JSON.parse(json);
      if (
        ["textDocument/didOpen", "textDocument/didChange"].includes(
          message.method,
        )
      ) {
        const document = message.params.textDocument;
        const file = decodeURIComponent(
          new URL(document.uri).pathname.replace(/^\//, ""),
        );
        const changes = message.params.contentChanges;
        const text =
          message.method === "textDocument/didOpen"
            ? document.text
            : changes?.[0]?.text;
        if (
          typeof text !== "string" ||
          (changes && (changes.length !== 1 || changes[0].range))
        )
          recheck.tracker.invalid =
            "An unsupported editor change invalidated formula tracking. Load a new report.";
        else recheck.tracker.observe(file, text);
        recheckRevision++;
      }
    }
    if (!wasmLsp) wasmLsp = new WasmLsp(active().kb);
    return { out: wasmLsp.handleMessage(json) };
  },

  /**
   * Apply the server's pending debounced reloads (see `WasmLsp.flushReloads`)
   * and return the messages they produce -- the `publishDiagnostics` a
   * `didChange` defers. `force` applies them regardless of the debounce.
   */
  lspFlush({ force }: { force?: boolean } = {}): { out: string[] } {
    if (!wasmLsp) return { out: [] };
    return { out: wasmLsp.flushReloads(!!force) };
  },

  /**
   * Validate scratch input (the Ask/Tell box, or an editor buffer with no
   * backing file) in a THROWAWAY session — never the live KB. That session has
   * no SUMO loaded, so every symbol reference reads "unknown"; only `parse`
   * diagnostics are meaningful without context, so the rest are dropped.
   */
  validateFormula({ kif }: { kif: string }): { diagnostics: Diagnostic[] } {
    const diagnostics = newSession()
      .validateFormula(kif)
      .filter((d) => d.kind === "parse");
    return { diagnostics };
  },

  // Ask/Tell live validation: assertions + query in one scratch session
  // against the LIVE KB, so symbol references resolve and the assertions'
  // own declarations are in scope for the query.
  validateScratch({
    assertions,
    query,
  }: {
    assertions?: string;
    query?: string;
  }): { assertions: Diagnostic[]; query: Diagnostic[] } {
    return active().validateScratch(assertions || "", query || "");
  },

  parseTest({ name, text }: { name: string; text: string }): {
    test: ParsedTest;
  } {
    return { test: parseTest(name, text) };
  },
  parseTptpTest({
    name,
    text,
    remap,
  }: {
    name: string;
    text: string;
    remap?: boolean;
  }): { test: ParsedTest } {
    return { test: parseTptpTest(name, text, !!remap) };
  },

  search({
    query,
    limit,
    language,
    kind,
    wordnetOnly,
    taxonomy,
  }: {
    query: string;
    limit?: number;
    language?: string;
    kind?: string;
    wordnetOnly?: boolean;
    taxonomy?: TaxConstraint[];
  }): { hits: SearchHit[] } {
    // WordNet is loaded eagerly at boot (see boot.ts / kb-cache.ts); if that
    // failed or hasn't finished, `search` just runs without WordNet hits --
    // the SDK/wasm session tolerates no lexicon installed.
    return {
      hits: active().search(query, {
        limit: limit ?? 100,
        language,
        kind,
        wordnetOnly,
        taxonomy,
      }),
    };
  },
  matchingAxioms({ formula }: { formula: string }): { axioms: AuditFocus[] } {
    return { axioms: active().matchingAxioms(formula) };
  },
  manpage({ symbol }: { symbol: string }): { page: ManPage | null } {
    return { page: active().manpage(symbol) };
  },
  taxonomy({ symbol }: { symbol: string }): {
    tax: ReturnType<Session["taxonomy"]>;
  } {
    return { tax: active().taxonomy(symbol) };
  },
  naturalLanguages(): { languages: Array<{ symbol: string; label: string }> } {
    return { languages: active().naturalLanguages() };
  },
  renderNl({
    kif,
    language,
    genericVars,
  }: {
    kif: string;
    language: string;
    genericVars?: boolean;
  }): { text: string } {
    return { text: active().renderNl(kif, language, genericVars) };
  },

  translateCelt({
    text,
    options,
    context,
  }: {
    text: string;
    options?: CeltOptions;
    context?: string;
  }): {
    translation: CeltTranslation;
  } {
    return { translation: active().translateCelt(text, options, context) };
  },

  prove(args: Parameters<typeof prove>[0]) {
    return prove(args);
  },

  /** Batch grading needs no proof graph, prose, or translated input on the page. */
  proveTest(args: { assertions: string; query: string; config: ProverConfig }) {
    const {
      result: { status, proved },
    } = prove({ ...args, session: "__tq_test__" }, true);
    return { result: { status, proved } };
  },

  audit({
    config,
    request,
    reportFiles,
  }: {
    config?: ProverConfig;
    request?: AuditRequest;
    reportFiles?: ReportFile[];
  }): {
    reportContext?: ReturnType<typeof reportContext>;
    result: AuditResult;
  } {
    active().configure(makeConfig(config));
    const context = reportContext(reportFiles, config, {
      command: "audit",
      request,
    });
    const result = active().auditConsistency(request);
    return { result, reportContext: context };
  },

  /** Capture targets only after the report's exact inputs have been loaded. */
  prepareAuditRecheck({
    files,
    positions,
    config,
    limit,
  }: {
    files: { name: string; text: string }[];
    positions: { seed: number; step: number }[];
    config: ProverConfig;
    limit: number;
  }) {
    recheck = null;
    recheckRevision++;
    const targets: RecheckTarget[] = active().kb.auditTargets(positions);
    const tracker = new AuditRecheckTracker(files, targets, (file, text) =>
      active().kb.auditDocument(file, text),
    );
    const reason = tracker.validate(active().kb.auditSources());
    if (reason) throw new Error(reason);
    recheck = { tracker, config: { ...config }, limit };
    return recheckState();
  },

  auditRecheckStatus() {
    // Apply pending editor changes before inspecting or rechecking the live KB.
    wasmLsp?.flushReloads(true);
    return recheckState();
  },

  recheckAudit({
    index,
    revision,
    reportFiles,
  }: {
    index: number;
    revision: number;
    reportFiles?: ReportFile[];
  }): {
    reportContext?: ReturnType<typeof reportContext>;
    result: AuditResult;
  } {
    const state = recheckState();
    if (!state.available || !recheck) throw new Error(state.reason);
    if (revision !== recheckRevision)
      throw new Error(
        "The knowledge base changed during rechecking. Run the recheck again.",
      );
    try {
      const focus = recheck.tracker.focus(index);
      active().configure(makeConfig(recheck.config));
      const request = { focus, count: 1, batch: 1, limit: recheck.limit };
      const context = reportContext(reportFiles, recheck.config, {
        command: "audit",
        request,
      });
      return {
        result: active().auditConsistency(request),
        reportContext: context,
      };
    } catch (e) {
      recheck.tracker.invalid = e instanceof Error ? e.message : String(e);
      throw e;
    }
  },

  /** The engine's default selection params and built-in strategy presets
   *  (the first is the shipping default), for the prover options form. */
  proverDefaults(): {
    selection: SelectionParams;
    presets: StrategyPreset[];
  } {
    return {
      selection: Config.selectionDefaults(),
      presets: Config.strategyPresets(),
    };
  },

  /** The sentence enclosing UTF-8 byte `offset` of loaded file `file`. */
  sentenceAt({ file, offset }: { file: string; offset: number }): {
    focus: AuditFocus | null;
  } {
    return { focus: active().sentenceAt(file, offset) };
  },

  /** Every contradiction recorded in the KB's findings cache, newest first. */
  auditFindings(): AuditFinding[] {
    return active().auditFindings();
  },

  /** Record a contradiction report's entries whose cited axioms are all
   *  loaded, under the label `origin`. */
  importContradictions({
    json,
    origin,
  }: {
    json: string;
    origin: string;
  }): ImportOutcome {
    return active().importContradictions(json, origin);
  },

  clearAuditFindings() {
    active().clearAuditFindings();
  },
};

/** The worker's RPC surface, as the page's `call` reads it (see
 *  services/sigma.ts): command name -> its args and result. */
export type Handlers = typeof handlers;
