//! KB persistence — the unified cache-snapshot path.
//!
//! `open` / `open_dir` bring every persisted cache up over a record store
//! (`attach_caches`) and `persist` writes them back (`flush_caches`).  Paged
//! caches keep one record per entry and read entries on demand; the rest
//! round-trip as whole blobs.  The byte-snapshot and clone paths stay
//! wholesale (`snapshot_caches` / `restore_caches_from`).  Either way the whole
//! KB state -- source AST, sentences + provenance, symbols, sessions/axiom
//! status, and the eager indices/taxonomy -- goes through the one
//! backend-agnostic seam.

use crate::layer::TopLayer;
#[cfg(feature = "persist")]
use crate::persist::LmdbEnv;
use crate::persist::PersistenceEngine;
#[cfg(any(feature = "persist", feature = "lsm-store"))]
use crate::persist::{PersistenceBackend, Store};
#[cfg(any(feature = "persist", feature = "lsm-store"))]
use crate::progress::{DynSink, SinkGuard};
use crate::semantics::SemanticLayer;
use crate::{DiagResult, Diagnostic};

use super::KnowledgeBase;

impl<L: TopLayer> KnowledgeBase<L> {
    /// A fresh stack thawed from `backend`. With a `template`, the stack
    /// carries the template's configuration -- cache config (disabled caches,
    /// thread count) and layer config such as a configured prover backend --
    /// via [`TopLayer::fresh_config_clone`]; without one, every setting is the
    /// default. Snapshot keys the layer doesn't recognize are left to rebuild,
    /// and each cache's `initialize` skips the thawed ones.
    #[cfg(feature = "snapshot")]
    fn thawed_layer(template: Option<&L>, backend: &PersistenceEngine) -> DiagResult<L> {
        let layer = Self::empty_layer(template);
        layer.restore_caches_from(backend)?;
        layer.initialize_caches();
        Ok(layer)
    }

    /// A fresh, empty stack carrying `template`'s configuration, or defaults.
    #[cfg(feature = "snapshot")]
    fn empty_layer(template: Option<&L>) -> L {
        use crate::syntactic::SyntacticLayer;

        match template {
            Some(t) => {
                let cfg = t.cache_config().clone();
                t.fresh_config_clone(SemanticLayer::with_config(
                    SyntacticLayer::with_config(&cfg),
                    &cfg,
                ))
            }
            None => L::from_semantic(SemanticLayer::new(SyntacticLayer::default())),
        }
    }

    /// Open the LMDB store at `path` into a KB with default settings. Use
    /// [`open_like`](Self::open_like) to keep a configured layer's settings
    /// (e.g. an external prover backend).
    #[cfg(feature = "persist")]
    pub fn open(path: &std::path::Path, sink: Option<DynSink>) -> DiagResult<Self> {
        Self::open_from(None, Self::native_store(path)?, sink)
    }

    /// The store kept at `path`: LMDB, or the directory store when it is
    /// compiled in and `SIGMAKEE_STORE=lsm` asks for it.
    #[cfg(feature = "persist")]
    fn native_store(path: &std::path::Path) -> DiagResult<Store> {
        #[cfg(feature = "lsm-store")]
        if std::env::var_os("SIGMAKEE_STORE").is_some_and(|choice| choice == "lsm") {
            let dir = crate::lsm::FsDir::new(path).map_err(|e| {
                Diagnostic::new_error(
                    "db",
                    "error",
                    format!("cannot open {}: {e}", path.display()),
                )
            })?;
            return Ok(Store::Lsm(std::sync::Arc::new(
                crate::persist::LsmStore::open(std::sync::Arc::new(dir))?,
            )));
        }
        Ok(Store::Lmdb(std::sync::Arc::new(LmdbEnv::open(path)?)))
    }

    /// Open the LMDB store at `path` into a new KB carrying this KB's settings
    /// -- cache config and layer config such as the prover backend -- but none
    /// of its contents. The new KB shares this KB's cache config.
    #[cfg(feature = "persist")]
    pub fn open_like(&self, path: &std::path::Path, sink: Option<DynSink>) -> DiagResult<Self> {
        Self::open_from(Some(&self.layer), Self::native_store(path)?, sink)
    }

    /// Replace this KB's contents with the store kept in `dir`, keeping this
    /// KB's settings and progress sink, and stay attached to it:
    /// [`persist`](Self::persist) writes back to the same directory.  An
    /// empty directory becomes an empty store.  Entries of the paged caches
    /// are read from the store on demand rather than loaded up front.
    ///
    /// A store this KB is already attached to is closed first (see
    /// [`close_store`](Self::close_store)), so on an error such a KB is left
    /// empty; a KB with no store keeps its contents.
    #[cfg(feature = "lsm-store")]
    pub fn open_dir(&mut self, dir: impl crate::lsm::Dir) -> DiagResult<()> {
        if self.db.is_some() {
            self.close_store();
        }
        let store = Store::Lsm(std::sync::Arc::new(crate::persist::LsmStore::open(
            std::sync::Arc::new(dir),
        )?));
        *self = Self::open_from(Some(&self.layer), store, self.progress.clone())?;
        Ok(())
    }

    /// Detach from the attached store and release its files, leaving this KB
    /// empty with its settings.  Nothing unsaved is written: call
    /// [`persist`](Self::persist) first to keep it.  The store's files must
    /// not be truncated, replaced or reopened while a KB is still attached.
    #[cfg(feature = "lsm-store")]
    pub fn close_store(&mut self) {
        let mut empty = Self::from_layer(Self::empty_layer(Some(&self.layer)));
        empty.progress = self.progress.clone();
        *self = empty;
    }

    #[cfg(any(feature = "persist", feature = "lsm-store"))]
    fn open_from(template: Option<&L>, store: Store, sink: Option<DynSink>) -> DiagResult<Self> {
        let _sink_guard = SinkGuard::install(sink.clone());
        let layer = Self::empty_layer(template);
        layer.attach_caches(&store.backend(), &store.records())?;
        layer.initialize_caches();
        let mut kb = Self::from_layer(layer);
        kb.db = Some(store);
        kb.progress = sink;
        kb.discard_unfinished_ingests()?;
        Ok(kb)
    }

    /// Produce an independent, fully in-memory copy of this KB with the same
    /// settings.
    ///
    /// Snapshots every persistable cache into an in-memory blob store and thaws
    /// it into a brand-new stack, so nothing touches disk and the copy is
    /// independent (this is not `Clone`). The clone is detached (`db: None`):
    /// mutating it leaves this KB untouched.
    #[cfg(feature = "snapshot")]
    pub fn snapshot_clone(&self) -> DiagResult<Self> {
        with_guard!(self);

        let mut backend = PersistenceEngine::memory();
        self.layer.snapshot_caches(&mut backend)?;
        let mut kb = Self::from_layer(Self::thawed_layer(Some(&self.layer), &backend)?);
        kb.progress = self.progress.clone();
        Ok(kb)
    }

    /// Freeze the entire KB into a self-contained byte buffer.
    ///
    /// Snapshots every persistable cache into an in-memory blob store (no disk,
    /// no heed), then bincode-encodes the blob map. The bytes round-trip through
    /// [`restore_from_bytes`](Self::restore_from_bytes) /
    /// [`restore_bytes`](Self::restore_bytes) into an independent KB.
    ///
    /// This is the browser freeze/thaw seam: a built KB can be handed to JS as a
    /// `Uint8Array`, stashed in IndexedDB, and thawed on a later visit without
    /// re-ingesting. Requires the `snapshot` feature (heed-free; compiles on
    /// wasm32, unlike [`persist`](Self::persist)).
    #[cfg(feature = "snapshot")]
    pub fn snapshot_bytes(&self) -> DiagResult<Vec<u8>> {
        with_guard!(self);

        let mut backend = PersistenceEngine::memory();
        self.layer.snapshot_caches(&mut backend)?;
        let map = match backend {
            PersistenceEngine::Memory(m) => m.into_map(),
            _ => unreachable!("memory() constructs the Memory variant"),
        };
        bincode::serialize(&map)
            .map_err(|e| Diagnostic::new_error("snapshot", "serialize", e.to_string()).into())
    }

    /// Thaw a KB previously frozen by [`snapshot_bytes`](Self::snapshot_bytes)
    /// into a fresh, detached (`db: None`) KB with default settings. Use
    /// [`restore_bytes`](Self::restore_bytes) to keep a configured KB's
    /// settings.
    #[cfg(feature = "snapshot")]
    pub fn restore_from_bytes(bytes: &[u8]) -> DiagResult<Self> {
        let layer = Self::thawed_layer(None, &Self::bytes_backend(bytes)?)?;
        Ok(Self::from_layer(layer))
    }

    /// Replace this KB's contents with a KB frozen by
    /// [`snapshot_bytes`](Self::snapshot_bytes), keeping this KB's settings
    /// (cache config, prover backend), progress sink, and attached database.
    #[cfg(feature = "snapshot")]
    pub fn restore_bytes(&mut self, bytes: &[u8]) -> DiagResult<()> {
        self.layer = Self::thawed_layer(Some(&self.layer), &Self::bytes_backend(bytes)?)?;
        Ok(())
    }

    #[cfg(feature = "snapshot")]
    fn bytes_backend(bytes: &[u8]) -> DiagResult<PersistenceEngine<'static>> {
        use crate::persist::MemoryBackend;
        use std::collections::HashMap;

        let map: HashMap<String, Vec<u8>> = bincode::deserialize(bytes)
            .map_err(|e| Diagnostic::new_error("snapshot", "deserialize", e.to_string()))?;
        Ok(PersistenceEngine::Memory(MemoryBackend::from_map(map)))
    }

    /// Write the entire KB back to its attached store: paged caches write the
    /// records that changed since the last persist, the rest their whole blob.
    ///
    /// The write is atomic (one backend `commit`), so everything on disk is
    /// mutually consistent.
    ///
    /// # Errors
    ///
    /// Fails when no database is attached (the KB was not built with
    /// [`Self::open`] or attached with `open_dir`): nothing would reach
    /// disk, so reporting success would be a lie.
    #[cfg(any(feature = "persist", feature = "lsm-store"))]
    pub fn persist(&self) -> DiagResult<()> {
        with_guard!(self);
        let Some(store) = &self.db else {
            return Err(Box::new(Diagnostic::new_error(
                "db",
                "no-db",
                "cannot persist: no database is attached to this knowledge base",
            )));
        };
        // Fold deferred promotions into the SInE index so the store holds it
        // built; otherwise every open would redo that work on first use.
        self.layer.semantic().syntactic.sine_current(|_| ());
        // The same for the stats: an opened store then answers them without
        // reading its sentences.
        let _ = self.layer.semantic().kb_stats();
        let mut backend = store.backend();
        profile_span!(self, "persist: write caches to the store");
        loop {
            let written = self.layer.flush_caches(&mut backend);
            if written.is_ok() || !backend.recover()? {
                return written;
            }
        }
    }
}

#[cfg(all(test, feature = "snapshot", feature = "native-prover"))]
mod snapshot_bytes_tests {
    use super::KnowledgeBase;
    use crate::ProverLayer;

    #[test]
    fn kb_round_trips_through_bytes() {
        // Build + promote a small theory, freeze to bytes, thaw into a fresh KB,
        // and confirm the thawed KB carries the promoted axioms and can prove.
        let mut master = KnowledgeBase::<ProverLayer>::new_native();
        let r = master.reload_kif(
            "(subclass Dog Mammal)\n(subclass Mammal Animal)\n(instance Rex Dog)",
            &std::path::PathBuf::from("s.kif"),
            "s1",
        );
        assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
        master.make_session_axiomatic("s1").expect("promote");
        let roots_before = master.layer.semantic.syntactic.root_sids().len();
        assert_eq!(roots_before, 3, "three promoted roots");

        let bytes = master.snapshot_bytes().expect("snapshot_bytes");
        assert!(!bytes.is_empty(), "snapshot produced bytes");

        let thawed =
            KnowledgeBase::<ProverLayer>::restore_from_bytes(&bytes).expect("restore_from_bytes");
        assert_eq!(
            thawed.layer.semantic.syntactic.root_sids().len(),
            roots_before,
            "thawed KB carries the promoted axioms"
        );
        assert!(
            thawed.layer.semantic.syntactic.sym_id("Dog").is_some(),
            "thawed KB interns the master's symbols"
        );
    }
}

#[cfg(all(test, feature = "persist"))]
mod round_trip_tests {
    use crate::TranslationLayer;

    use super::*;
    use std::collections::HashSet;

    fn tmp_dir(name: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "sigmakee-persist-rt-{}-{}",
            name,
            std::process::id()
        ));
        p
    }

    #[test]
    fn persist_grows_a_full_map_and_writes_everything() {
        let dir = tmp_dir("grow");
        let _ = std::fs::remove_dir_all(&dir);
        let kif: String = (0..2000)
            .map(|i| format!("(subclass C{i} C{})\n", i + 1))
            .collect();
        {
            let env = std::sync::Arc::new(LmdbEnv::open_small(&dir).expect("open"));
            let floor = env.env.info().map_size;
            let mut kb =
                KnowledgeBase::<TranslationLayer>::open_from(None, Store::Lmdb(env.clone()), None)
                    .expect("attach");
            let r = kb.reload_kif(&kif, &std::path::PathBuf::from("grow.kif"), "s1");
            assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
            kb.make_session_axiomatic("s1").expect("promote");
            kb.persist().expect("persist through a full map");
            let map = env.env.info().map_size;
            assert!(map > floor, "the map grew past {floor}: {map}");
        }
        let env = std::sync::Arc::new(LmdbEnv::open_small(&dir).expect("reopen"));
        let kb = KnowledgeBase::<TranslationLayer>::open_from(None, Store::Lmdb(env), None)
            .expect("reattach");
        assert_eq!(kb.layer.semantic.syntactic.root_sids().len(), 2000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kb_round_trips_through_lmdb() {
        let dir = tmp_dir("kb-rt");
        let _ = std::fs::remove_dir_all(&dir);

        // --- Build, promote, persist to disk ---
        let (sub_id, roots_before, gen_before) = {
            let mut kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("open new DB");
            // File-style ingest: inline `tell`s are transient super-hypotheses
            // and cannot be promoted — promotable content must arrive as a
            // source file.
            let r = kb.reload_kif(
                "(subclass Dog Animal)\n(instance Fido Dog)",
                &std::path::PathBuf::from("rt.kif"),
                "s1",
            );
            assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
            #[cfg(feature = "external-prover")]
            kb.make_session_axiomatic("s1").expect("promote");
            #[cfg(not(feature = "external-prover"))]
            kb.make_session_axiomatic("s1").expect("promote");

            let syn = &kb.layer.semantic.syntactic;
            let sub = syn.sym_id("subclass").expect("subclass interned");
            let roots: HashSet<crate::SentenceId> = syn.root_sids().into_iter().collect();
            let generality = syn.sine.generality(sub);
            assert_eq!(roots.len(), 2, "two roots before persist");
            assert!(generality > 0, "SInE populated before persist");

            kb.persist().expect("persist to LMDB");
            (sub, roots, generality)
        };

        // --- Reopen from disk; assert every cache restored ---
        {
            let kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("reopen DB");
            let syn = &kb.layer.semantic.syntactic;
            let roots_after: HashSet<crate::SentenceId> = syn.root_sids().into_iter().collect();

            assert_eq!(
                roots_after, roots_before,
                "root sentences restored from LMDB"
            );
            assert_eq!(kb.sine_axiom_count(), 2, "SInE axiom count restored");
            assert_eq!(
                syn.sine.generality(sub_id),
                gen_before,
                "SInE generality restored"
            );
            for sid in &roots_before {
                assert!(syn.sentence(*sid).is_some(), "sentence body restored");
                assert!(syn.is_axiom(*sid), "axiom status (promoted set) restored");
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopened_lmdb_kb_clones_its_cold_entries() {
        let dir = tmp_dir("kb-clone");
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("open new DB");
            let r = kb.reload_kif(
                "(subclass Dog Animal)\n(instance Fido Dog)",
                &std::path::PathBuf::from("rt.kif"),
                "s1",
            );
            assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
            kb.make_session_axiomatic("s1").expect("promote");
            kb.persist().expect("persist to LMDB");
        }
        {
            let kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("reopen DB");
            let clone = kb.snapshot_clone().expect("clone a reopened KB");
            let syn = &clone.layer.semantic.syntactic;
            assert_eq!(syn.root_sids().len(), 2, "clone carries the stored roots");
            assert_eq!(
                syn.occurrences_of("Dog").len(),
                2,
                "clone carries occurrences"
            );
            assert_eq!(clone.sine_axiom_count(), 2, "clone carries the SInE index");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_origin_round_trips_through_lmdb() {
        use crate::types::{FileOrigin, LocalProvenance};

        let dir = tmp_dir("file-origin-rt");
        let _ = std::fs::remove_dir_all(&dir);

        let origin = FileOrigin::Local(LocalProvenance {
            mtime_secs: 1_700_000_000,
            content_hash: 0xABCD1234,
        });
        {
            let mut kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("open new DB");
            let sf = crate::types::SourceFile {
                parser: crate::Parser::Kif { options: None },
                name: "origin.kif".to_string(),
                path: std::path::PathBuf::from("origin.kif"),
                origin: origin.clone(),
                contents: "(subclass Cat Animal)".to_string(),
                prebuilt: None,
            };
            let r = kb.load(sf, "s1");
            assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
            assert_eq!(
                kb.file_origin("origin.kif"),
                Some(origin.clone()),
                "origin recorded in-memory right after ingest"
            );
            kb.persist().expect("persist to LMDB");
        }

        let kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("reopen DB");
        assert_eq!(
            kb.file_origin("origin.kif"),
            Some(origin),
            "origin restored from LMDB"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_clone_is_independent() {
        let dir = tmp_dir("snap-clone");
        let _ = std::fs::remove_dir_all(&dir);

        // Master: one promoted axiom.
        let mut master = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("open");
        let r = master.reload_kif(
            "(subclass Dog Animal)",
            &std::path::PathBuf::from("m.kif"),
            "s1",
        );
        assert!(r.ok, "master ingest: {:?}", r.diagnostics);
        kb_promote(&mut master, "s1");
        assert_eq!(master.layer.semantic.syntactic.root_sids().len(), 1);

        // Clone carries the master's base...
        let mut clone = master.snapshot_clone().expect("snapshot_clone");
        assert!(
            clone.layer.semantic.syntactic.sym_id("Dog").is_some(),
            "clone must carry the master's promoted base"
        );
        assert_eq!(
            clone.layer.semantic.syntactic.root_sids().len(),
            1,
            "clone starts with exactly the master's axioms"
        );

        // ...then mutate ONLY the clone.
        let r = clone.reload_kif(
            "(subclass Cat Animal)",
            &std::path::PathBuf::from("c.kif"),
            "s2",
        );
        assert!(r.ok, "clone ingest: {:?}", r.diagnostics);
        kb_promote(&mut clone, "s2");
        assert!(
            clone.layer.semantic.syntactic.sym_id("Cat").is_some(),
            "clone gained Cat"
        );
        assert_eq!(
            clone.layer.semantic.syntactic.root_sids().len(),
            2,
            "clone now has both axioms"
        );

        // Master is untouched — no leak from the clone.
        assert!(
            master.layer.semantic.syntactic.sym_id("Cat").is_none(),
            "master must NOT see the clone's Cat"
        );
        assert_eq!(
            master.layer.semantic.syntactic.root_sids().len(),
            1,
            "master root count unchanged after cloning + mutating the clone"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn kb_promote(kb: &mut KnowledgeBase<TranslationLayer>, session: &str) {
        kb.make_session_axiomatic(session).expect("promote");
    }

    #[test]
    fn open_like_keeps_the_template_s_settings() {
        let dir = tmp_dir("open-like");
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("open new DB");
            let r = kb.reload_kif(
                "(subclass Dog Animal)",
                &std::path::PathBuf::from("ol.kif"),
                "ol.kif",
            );
            assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
            kb.make_session_axiomatic("ol.kif").expect("promote");
            kb.persist().expect("persist to LMDB");
        }

        let template = KnowledgeBase::<TranslationLayer>::new();
        template.cache_config().set_max_threads(5);
        let kb = template.open_like(&dir, None).expect("reopen");
        assert_eq!(kb.cache_config().max_threads(), 5);
        assert!(
            kb.layer.semantic.syntactic.sym_id("Dog").is_some(),
            "store contents thawed"
        );
        assert!(
            kb.db.is_some(),
            "the reopened KB stays attached to its store"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_finds_text_in_a_reopened_store_without_loading_sentences() {
        let dir = tmp_dir("search-text");
        let _ = std::fs::remove_dir_all(&dir);
        let file = std::path::PathBuf::from("s.kif");
        {
            let mut kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("open new DB");
            let r = kb.reload_kif(
                "(documentation Dog EnglishLanguage \"A loyal animal.\")\n(instance Rex Dog)",
                &file,
                "s.kif",
            );
            assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
            kb_promote(&mut kb, "s.kif");
            kb.persist().expect("persist");
        }
        let kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("reopen");
        let hits = kb.search("loyal", &crate::SearchOpts::default());
        assert_eq!(
            hits.iter().map(|h| h.symbol.as_str()).collect::<Vec<_>>(),
            ["Dog"]
        );
        assert_eq!(hits[0].text, "A loyal animal.");
        assert_eq!(
            kb.layer.semantic.syntactic.sentences.entries().loaded_len(),
            0,
            "the text scan reads no sentence"
        );
        drop(kb);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopened_kb_reads_source_formulas_on_demand_and_persists_edits() {
        let dir = tmp_dir("paged-source");
        let _ = std::fs::remove_dir_all(&dir);
        let file = std::path::PathBuf::from("p.kif");
        {
            let mut kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("open new DB");
            let r = kb.reload_kif(
                "(subclass Dog Animal)\n(instance Fido Dog)\n(instance Rex Dog)",
                &file,
                "p.kif",
            );
            assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
            kb_promote(&mut kb, "p.kif");
            kb.persist().expect("persist");
        }
        {
            let mut kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("reopen");
            let syn = &kb.layer.semantic.syntactic;
            let source = syn.source.entries();
            assert_eq!(source.loaded_len(), 0, "no source formula loaded at open");
            assert_eq!(source.len(), 3, "all three are reachable in the store");
            assert_eq!(
                syn.sentences.entries().loaded_len(),
                0,
                "no sentence loaded at open"
            );
            assert_eq!(syn.occurrences.entries().loaded_len(), 0);
            assert_eq!(syn.axiom_index.entries().loaded_len(), 0);
            assert_eq!(
                syn.loaded_sentence_side_entries(),
                0,
                "side tables stay on disk"
            );
            assert_eq!(syn.loaded_source_references(), 0);
            assert_eq!(syn.num_roots(), 3, "the root count needs no table read");
            assert_eq!(syn.root_sids().len(), 3);
            assert_eq!(
                syn.loaded_sentence_side_entries(),
                0,
                "listing roots keeps nothing"
            );

            // The persisted residue index answers a pattern lookup, which
            // then loads only the sentences it has to check.
            assert_eq!(kb.lookup("(instance ?X Dog)").len(), 2);
            assert!(syn.sentences.entries().loaded_len() <= 2);
            let fido = syn.sym_id("Fido").expect("Fido interned");
            assert_eq!(kb.occurrences_of(fido).len(), 1);
            assert_eq!(syn.occurrences.entries().loaded_len(), 1);
            assert_eq!(
                syn.source.entries().loaded_len(),
                1,
                "positions are read off the one formula that mentions Fido"
            );

            // A sentence decoded on demand shares the symbol table's names.
            let sid = kb.lookup("(subclass Dog Animal)")[0];
            let sentence = syn.sentence(sid).expect("sentence body");
            let crate::types::Element::Symbol(head) = &sentence.elements[0] else {
                panic!("symbol-headed sentence");
            };
            let interned = syn.sym_name(head.id()).expect("head symbol interned");
            assert_eq!(head.as_str(), "subclass");
            assert!(std::sync::Arc::ptr_eq(&head.name(), &interned.name()));

            let roots = kb.file_roots("p.kif");
            assert_eq!(roots.len(), 3);
            let loaded = syn.source.entries().loaded_len();
            let span = kb
                .layer
                .semantic
                .syntactic
                .source_span(roots[0])
                .expect("root has a source span");
            assert_eq!(&*span.file, "p.kif");
            assert!(
                syn.source.entries().loaded_len() <= loaded + 1,
                "one lookup loads at most one formula"
            );

            // Drop Rex, add Spot; only that delta should need writing back.
            let r = kb.reload_kif(
                "(subclass Dog Animal)\n(instance Fido Dog)\n(instance Spot Dog)",
                &file,
                "p.kif",
            );
            assert!(r.ok, "re-ingest failed: {:?}", r.diagnostics);
            kb.commit("p.kif");
            kb.persist().expect("persist edit");
        }
        {
            let kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("reopen edited");
            let syn = &kb.layer.semantic.syntactic;
            assert_eq!(syn.source.entries().len(), 3);
            assert_eq!(kb.file_roots("p.kif").len(), 3);
            assert!(syn.sym_id("Spot").is_some());
            assert!(syn.sym_id("Rex").is_none(), "the dropped formula is gone");
            let mut dogs: Vec<String> = kb
                .lookup("(instance ?X Dog)")
                .into_iter()
                .map(|sid| crate::syntactic::display::sentence_to_plain_kif(sid, syn))
                .collect();
            dogs.sort();
            assert_eq!(dogs, ["(instance Fido Dog)", "(instance Spot Dog)"]);
            let dog = syn.sym_id("Dog").expect("Dog interned");
            assert_eq!(kb.occurrences_of(dog).len(), 3);

            // The axiom index must match a KB that never left memory.
            let mut mem = KnowledgeBase::<TranslationLayer>::new();
            let r = mem.reload_kif(
                "(subclass Dog Animal)\n(instance Fido Dog)\n(instance Rex Dog)",
                &file,
                "p.kif",
            );
            assert!(r.ok);
            kb_promote(&mut mem, "p.kif");
            let r = mem.reload_kif(
                "(subclass Dog Animal)\n(instance Fido Dog)\n(instance Spot Dog)",
                &file,
                "p.kif",
            );
            assert!(r.ok);
            mem.commit("p.kif");
            assert_eq!(
                syn.axiom_sentences_of(dog),
                mem.layer.semantic.syntactic.axiom_sentences_of(dog)
            );
            assert_eq!(
                syn.sentences.referenced_symbols().len(),
                6,
                "subclass, instance, Dog, Animal, Fido, Spot"
            );
            for sid in kb.file_roots("p.kif") {
                assert!(
                    syn.source_span(sid).is_some(),
                    "every root still has its source"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Everything observable about what `file` contributes, order-free.
    fn contents(kb: &KnowledgeBase<TranslationLayer>, file: &str) -> Vec<String> {
        let syn = &kb.layer.semantic.syntactic;
        let mut roots: Vec<String> = kb
            .file_roots(file)
            .into_iter()
            .map(|sid| crate::syntactic::display::sentence_to_plain_kif(sid, syn))
            .collect();
        roots.sort();
        let mut hashes = kb.file_hashes(file);
        hashes.sort_unstable();
        let mut symbols: Vec<String> = kb.iter_symbols().map(|(_, name)| name).collect();
        symbols.sort();
        roots.push(format!("hashes={hashes:?}"));
        roots.push(format!("symbols={symbols:?}"));
        roots.push(format!("source_records={}", syn.source.entries().len()));
        roots.push(format!("sentences={}", syn.sentences.entries().len()));
        roots
    }

    const V1: &str = "(subclass Dog Animal)\n(instance Fido Dog)\n(instance Rex Dog)\n\
                      (=> (instance ?X Dog) (instance ?X Animal))\n(instance Rex Dog)\n\
                      (subclass Cat Animal)\n(instance Tom Cat)";
    const V2: &str = "(subclass Dog Animal)\n(instance Spot Dog)\n(instance Fido Dog)\n\
                      (subclass Cat Animal)\n(instance Tom Cat)\n(instance Tom Cat)\n\
                      (instance Felix Cat)";

    #[test]
    fn batched_ingest_matches_whole_ingest_across_a_load_and_a_reload() {
        let dir = tmp_dir("batched");
        let _ = std::fs::remove_dir_all(&dir);
        let file = std::path::PathBuf::from("b.kif");

        let mut whole = KnowledgeBase::<TranslationLayer>::new();
        let mut batched = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("open");
        batched.cache_config().set_ingest_batch(2);

        for text in [V1, V2] {
            let w = whole.reload_kif(text, &file, "b.kif");
            let b = batched.reload_kif(text, &file, "b.kif");
            assert!(
                w.ok && b.ok,
                "ingest: {:?} / {:?}",
                w.diagnostics,
                b.diagnostics
            );
            let codes = |r: &crate::IngestResult| -> Vec<&'static str> {
                r.diagnostics.iter().map(|d| d.code).collect()
            };
            assert_eq!(codes(&b), codes(&w), "same duplicate warnings");
            assert_eq!(codes(&b), ["duplicate-formula"]);
            assert_eq!(contents(&batched, "b.kif"), contents(&whole, "b.kif"));
            assert!(
                batched
                    .layer
                    .semantic
                    .syntactic
                    .source
                    .side()
                    .unfinished()
                    .is_empty(),
                "a finished ingest leaves nothing pending"
            );
            kb_promote(&mut whole, "b.kif");
            kb_promote(&mut batched, "b.kif");
            whole.commit("b.kif");
            batched.commit("b.kif");
            batched.persist().expect("persist");
        }
        let expected = contents(&whole, "b.kif");
        drop(batched);

        let reopened = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("reopen");
        assert_eq!(contents(&reopened, "b.kif"), expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_interrupted_batched_ingest_is_undone_when_the_store_is_reopened() {
        use crate::cache::events::{Event, SourcePart};
        use crate::layer::Layer;

        let dir = tmp_dir("interrupted");
        let _ = std::fs::remove_dir_all(&dir);
        let file = std::path::PathBuf::from("i.kif");
        let expected = {
            let mut kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("open");
            let r = kb.reload_kif(V1, &file, "i.kif");
            assert!(r.ok, "ingest: {:?}", r.diagnostics);
            kb_promote(&mut kb, "i.kif");
            kb.persist().expect("persist");
            let expected = contents(&kb, "i.kif");

            // The first batch of a reload to V2 lands and is saved; the
            // process then dies before the rest and the closing step.
            let (tokens, _) = crate::parse::kif::tokenize(
                "(subclass Dog Animal)\n(instance Spot Dog)\n(instance Felix Cat)",
                "i.kif",
            );
            let (nodes, errors) = crate::parse::kif::parse(tokens, "i.kif");
            assert!(errors.is_empty());
            let mut source = crate::types::SourceFile::kif(file.clone(), String::new());
            source.prebuilt = Some(nodes);
            let _ = kb.layer.cascade(vec![Event::SourceAdded {
                session: std::sync::Arc::new("i.kif".to_string()),
                file: source,
                staged: false,
                part: SourcePart::Batch,
            }]);
            kb.persist().expect("persist batch");
            let syn = &kb.layer.semantic.syntactic;
            assert!(syn.sym_id("Spot").is_some(), "the batch is in");
            assert_eq!(syn.source.side().unfinished().len(), 1);
            expected
        };

        let kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("reopen");
        let syn = &kb.layer.semantic.syntactic;
        assert!(syn.source.side().unfinished().is_empty());
        assert!(syn.sym_id("Spot").is_none());
        assert!(syn.sym_id("Felix").is_none());
        assert_eq!(contents(&kb, "i.kif"), expected);
        drop(kb);

        // The clean-up was itself made durable.
        let kb = KnowledgeBase::<TranslationLayer>::open(&dir, None).expect("reopen again");
        assert_eq!(contents(&kb, "i.kif"), expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_without_a_database_is_an_error() {
        let kb = KnowledgeBase::<TranslationLayer>::new();
        let err = kb.persist().expect_err("nothing would reach disk");
        assert_eq!(err.code, "no-db");
    }
}

/// The tests every attachable store must pass: `$open` attaches a KB to a
/// `$Handle`, whose clones share one store.
#[cfg(all(test, feature = "lsm-store"))]
macro_rules! attached_store_tests {
    ($Handle:ty, $open:ident) => {
        use crate::TranslationLayer;

        use super::*;

        const SRC: &str = "(documentation Dog EnglishLanguage \"A loyal animal.\")\n\
                       (subclass Dog Animal)\n(instance Fido Dog)\n(instance Rex Dog)";

        fn loaded(file: &$Handle, src: &str) -> KnowledgeBase<TranslationLayer> {
            let mut kb = KnowledgeBase::<TranslationLayer>::new();
            kb.$open(file.clone()).expect("open store");
            let source = crate::SourceFile::kif(std::path::PathBuf::from("f.kif"), src.into());
            let r = kb.load_and_promote(source, "f.kif");
            assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
            kb.persist().expect("persist");
            kb
        }

        fn roots(kb: &KnowledgeBase<TranslationLayer>) -> Vec<String> {
            let syn = &kb.layer.semantic.syntactic;
            let mut roots: Vec<String> = kb
                .file_roots("f.kif")
                .into_iter()
                .map(|sid| crate::syntactic::display::sentence_to_plain_kif(sid, syn))
                .collect();
            roots.sort();
            roots
        }

        #[test]
        fn axiom_lineage_survives_a_reopen() {
            let file = <$Handle>::default();
            {
                let mut kb = KnowledgeBase::<TranslationLayer>::new();
                kb.$open(file.clone()).expect("open store");
                for name in ["P", "Q"] {
                    let source = crate::SourceFile::kif(
                        std::path::PathBuf::from(name),
                        "(subclass Dog Animal)".into(),
                    );
                    assert!(kb.load_and_promote(source, name).ok);
                }
                kb.persist().expect("persist");
            }

            let mut kb = KnowledgeBase::<TranslationLayer>::new();
            kb.$open(file).expect("reopen");
            let sid = *kb
                .layer
                .semantic
                .syntactic
                .by_head("subclass")
                .first()
                .expect("the shared sentence");
            assert_eq!(kb.files_of(sid), ["P", "Q"]);

            kb.reload_kif("", std::path::Path::new("P"), "P");
            kb.commit("P");
            assert!(
                kb.layer.semantic.syntactic.sessions.is_axiom(sid),
                "Q still promotes it"
            );
            assert_eq!(kb.files_of(sid), ["Q"]);
        }

        #[test]
        fn validation_findings_reopen_without_validating_again() {
            const FLAWED: &str = "(subclass Dog Animal)\n(Loves Fido Rex)";
            let file = <$Handle>::default();
            let found = {
                let kb = loaded(&file, FLAWED);
                let found = kb.validate(crate::ValidationTarget::All, None);
                assert!(!found.is_empty(), "the undeclared relation is a finding");
                kb.persist().expect("persist");
                found
            };

            let mut kb = KnowledgeBase::<TranslationLayer>::new();
            kb.$open(file).expect("reopen");
            let sid = *kb
                .layer
                .semantic
                .syntactic
                .by_head("Loves")
                .first()
                .expect("the flawed sentence");
            assert!(
                kb.layer.semantic.validate.peek(&sid).is_some(),
                "its findings come back with the store"
            );
            let again = kb.validate(crate::ValidationTarget::All, None);
            let codes = |ds: &[crate::Diagnostic]| {
                let mut c: Vec<_> = ds.iter().map(|d| (d.code, d.message.clone())).collect();
                c.sort();
                c
            };
            assert_eq!(codes(&again), codes(&found));
        }

        #[test]
        fn stats_reopen_without_counting_again() {
            let file = <$Handle>::default();
            let counted = {
                let kb = loaded(&file, SRC);
                kb.persist().expect("persist");
                kb.kb_stats()
            };
            assert!(counted.axioms > 0);

            let mut kb = KnowledgeBase::<TranslationLayer>::new();
            kb.$open(file).expect("reopen");
            assert!(
                kb.layer.semantic.kb_stats.is_populated(),
                "the counts come back with the store"
            );
            assert_eq!(*kb.kb_stats(), *counted);
        }

        #[test]
        fn a_kb_reopens_from_its_file_and_reads_sentences_on_demand() {
            let file = <$Handle>::default();
            let written = roots(&loaded(&file, SRC));
            assert_eq!(written.len(), 4);

            let mut kb = KnowledgeBase::<TranslationLayer>::new();
            kb.$open(file).expect("reopen");
            assert!(kb.db.is_some(), "stays attached to its store");
            assert_eq!(
                kb.layer.semantic.syntactic.sentences.entries().loaded_len(),
                0,
                "nothing is loaded up front"
            );
            let hits = kb.search("loyal", &crate::SearchOpts::default());
            assert_eq!(
                hits.iter().map(|h| h.symbol.as_str()).collect::<Vec<_>>(),
                ["Dog"]
            );
            assert_eq!(roots(&kb), written);
        }

        #[test]
        fn the_sine_index_reopens_unloaded_and_takes_an_edit() {
            const MORE: &str = "(subclass Cat Animal)\n(instance Tom Cat)";
            let file = <$Handle>::default();
            drop(loaded(&file, SRC));

            let mut kb = KnowledgeBase::<TranslationLayer>::new();
            kb.$open(file.clone()).expect("reopen");
            let sine = &kb.layer.semantic.syntactic.sine;
            assert_eq!(sine.cache().entries().loaded_len(), 0, "no counts loaded");
            assert_eq!(sine.cache().side().axioms.loaded_len(), 0);
            assert_eq!(sine.cache().side().triggers.loaded_len(), 0);
            assert_eq!(kb.sine_axiom_count(), 4);
            let dog = kb.layer.semantic.syntactic.sym_id("Dog").expect("Dog");
            assert_eq!(kb.layer.semantic.syntactic.sine.generality(dog), 4);

            let source = crate::SourceFile::kif(std::path::PathBuf::from("g.kif"), MORE.into());
            assert!(kb.load_and_promote(source, "g.kif").ok);
            kb.persist().expect("persist");
            drop(kb);

            let mut reopened = KnowledgeBase::<TranslationLayer>::new();
            reopened.$open(file).expect("reopen again");
            let mut fresh = KnowledgeBase::<TranslationLayer>::new();
            for (name, text) in [("f.kif", SRC), ("g.kif", MORE)] {
                let source = crate::SourceFile::kif(std::path::PathBuf::from(name), text.into());
                assert!(fresh.load_and_promote(source, name).ok);
            }
            assert_eq!(reopened.sine_axiom_count(), 6);
            let (got, want) = (
                &reopened.layer.semantic.syntactic,
                &fresh.layer.semantic.syntactic,
            );
            for name in ["Dog", "Cat", "Animal", "instance", "subclass", "Tom"] {
                let s = want.sym_id(name).expect(name);
                assert_eq!(
                    got.sine.generality(s),
                    want.sine_current(|i| i.generality(s))
                );
                let seed = std::collections::HashSet::from([s]);
                assert_eq!(
                    got.select_axioms(&seed, 2.0, None, true),
                    want.select_axioms(&seed, 2.0, None, true),
                    "selection from {name}"
                );
            }
        }

        /// `(instance X<i> Thing)` for every `i` in `range`, one per line.
        fn instances(range: std::ops::Range<u32>) -> String {
            range.map(|i| format!("(instance X{i} Thing)\n")).collect()
        }

        fn load(kb: &mut KnowledgeBase<TranslationLayer>, name: &str, text: String) {
            let source = crate::SourceFile::kif(std::path::PathBuf::from(name), text);
            assert!(
                kb.load_and_promote(source, name).ok,
                "{name} failed to load"
            );
        }

        #[test]
        fn a_common_symbol_s_lists_grow_without_being_reloaded() {
            let file = <$Handle>::default();
            let mut kb = KnowledgeBase::<TranslationLayer>::new();
            kb.$open(file.clone()).expect("open store");
            load(&mut kb, "a.kif", instances(0..1500));
            kb.persist().expect("persist");
            drop(kb);

            let mut kb = KnowledgeBase::<TranslationLayer>::new();
            kb.$open(file.clone()).expect("reopen");
            load(&mut kb, "b.kif", instances(1500..1520));
            let syn = &kb.layer.semantic.syntactic;
            let instance = syn.sym_id("instance").expect("instance");
            assert_eq!(
                syn.occurrences.get(&"X7".to_string()).map(|o| o.len()),
                Some(1)
            );
            for loaded in [
                syn.occurrences.entries().loaded_len(),
                syn.axiom_index.entries().loaded_len(),
                syn.sine.cache().side().triggers.loaded_len(),
            ] {
                assert!(loaded <= 25, "a common symbol's list was loaded: {loaded}");
            }
            kb.persist().expect("persist");
            drop(kb);

            let mut reopened = KnowledgeBase::<TranslationLayer>::new();
            reopened.$open(file.clone()).expect("reopen again");
            let mut fresh = KnowledgeBase::<TranslationLayer>::new();
            load(&mut fresh, "a.kif", instances(0..1500));
            load(&mut fresh, "b.kif", instances(1500..1520));
            let (got, want) = (
                &reopened.layer.semantic.syntactic,
                &fresh.layer.semantic.syntactic,
            );
            for name in ["instance", "Thing"] {
                let key = name.to_string();
                assert_eq!(got.occurrences.get(&key), want.occurrences.get(&key));
                assert_eq!(got.occurrences.get(&key).map(|o| o.len()), Some(1520));
            }
            assert_eq!(
                got.axiom_sentences_of(instance),
                want.axiom_sentences_of(instance)
            );
            assert_eq!(got.sine.generality(instance), 1520);
            let as_set = |l: std::sync::Arc<Vec<(usize, crate::SentenceId)>>| {
                l.iter().copied().collect::<std::collections::HashSet<_>>()
            };
            assert_eq!(
                as_set(got.sine_current(|i| i.axioms_of_symbol(instance))),
                as_set(want.sine_current(|i| i.axioms_of_symbol(instance)))
            );

            // Replacing the second file retracts its formulas from the lists.
            load(&mut reopened, "b.kif", instances(1500..1505));
            reopened.persist().expect("persist");
            drop(reopened);
            let mut last = KnowledgeBase::<TranslationLayer>::new();
            last.$open(file).expect("final reopen");
            let syn = &last.layer.semantic.syntactic;
            assert_eq!(
                syn.occurrences
                    .get(&"instance".to_string())
                    .map(|o| o.len()),
                Some(1505)
            );
            assert_eq!(syn.axiom_sentences_of(instance).len(), 1505);
            assert_eq!(syn.sine.generality(instance), 1505);
            assert_eq!(
                syn.sine_current(|i| i.axioms_of_symbol(instance)).len(),
                1505
            );
            assert_eq!(syn.occurrences.get(&"X1510".to_string()), None);
        }

        #[test]
        fn an_edit_persisted_to_the_file_is_what_reopens() {
            let file = <$Handle>::default();
            drop(loaded(&file, SRC));
            let edited = roots(&loaded(
                &file,
                "(subclass Dog Animal)\n(instance Spot Dog)\n(instance Rex Dog)",
            ));
            assert_eq!(edited.len(), 3);

            let mut kb = KnowledgeBase::<TranslationLayer>::new();
            kb.$open(file).expect("reopen");
            assert_eq!(roots(&kb), edited);
            assert!(kb.layer.semantic.syntactic.sym_id("Spot").is_some());
            assert!(
                kb.search("loyal", &crate::SearchOpts::default()).is_empty(),
                "the removed documentation is gone"
            );
        }

        #[test]
        fn opening_a_file_replaces_what_the_kb_held() {
            let file = <$Handle>::default();
            let mut kb = loaded(&<$Handle>::default(), SRC);
            kb.$open(file).expect("open empty store");
            assert!(roots(&kb).is_empty());
            assert!(kb.layer.semantic.syntactic.sym_id("Dog").is_none());
        }

        #[test]
        fn reopening_an_attached_kb_on_another_file_switches_stores() {
            let first = <$Handle>::default();
            let second = <$Handle>::default();
            drop(loaded(&second, "(instance Tom Cat)"));
            let mut kb = loaded(&first, SRC);
            kb.$open(second).expect("switch");
            assert_eq!(roots(&kb), ["(instance Tom Cat)"]);
            let mut back = KnowledgeBase::<TranslationLayer>::new();
            back.$open(first).expect("first store is intact");
            assert_eq!(roots(&back).len(), 4);
        }
    };
}

#[cfg(all(test, feature = "lsm-store"))]
mod lsm_store_tests {
    use crate::lsm::MemDir;

    attached_store_tests!(MemDir, open_dir);

    #[test]
    fn a_closed_store_reopens_with_what_was_saved() {
        let dir = MemDir::default();
        let mut kb = loaded(&dir, SRC);
        kb.close_store();
        assert!(kb.db.is_none());
        assert!(roots(&kb).is_empty(), "a closed KB is empty");
        assert!(kb.persist().is_err(), "nothing is attached any more");
        kb.open_dir(dir).expect("reopen");
        assert_eq!(roots(&kb).len(), 4);
    }

    #[test]
    fn a_directory_that_is_not_a_store_is_refused() {
        use crate::lsm::Dir;

        let garbage = MemDir::default();
        garbage
            .create("run-1")
            .expect("create")
            .append(&[7u8; 8192])
            .expect("write");

        let mut unattached = KnowledgeBase::<TranslationLayer>::new();
        let source = crate::SourceFile::kif(std::path::PathBuf::from("f.kif"), SRC.into());
        assert!(unattached.load_and_promote(source, "f.kif").ok);
        assert!(unattached.open_dir(garbage.clone()).is_err());
        assert_eq!(roots(&unattached).len(), 4, "an unattached KB is kept");

        let mut attached = loaded(&MemDir::default(), SRC);
        assert!(attached.open_dir(garbage).is_err());
        assert!(attached.db.is_none(), "its own store was closed first");
        assert!(roots(&attached).is_empty());
    }

    #[test]
    fn saves_append_to_the_store_and_leave_few_files() {
        use crate::lsm::Dir;

        let dir = MemDir::default();
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        kb.open_dir(dir.clone()).expect("open store");
        for round in 0..12u32 {
            load(
                &mut kb,
                &format!("{round}.kif"),
                instances(round * 100..round * 100 + 100),
            );
            kb.persist().expect("persist");
        }
        let files = dir.list().expect("list").len();
        assert!(files < 16, "{files} files after twelve saves");
        drop(kb);
        let mut reopened = KnowledgeBase::<TranslationLayer>::new();
        reopened.open_dir(dir).expect("reopen");
        let instance = reopened
            .layer
            .semantic
            .syntactic
            .sym_id("instance")
            .expect("instance");
        assert_eq!(
            reopened.layer.semantic.syntactic.sine.generality(instance),
            1200
        );
    }
}
