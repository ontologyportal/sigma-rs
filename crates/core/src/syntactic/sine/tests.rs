use super::*;
use crate::syntactic::SyntacticLayer;
use crate::types::{SentenceId, SymbolId};
use std::collections::HashSet;

/// Loads each KIF clause separately and returns root sids in the order the
/// clauses appear in `clauses`.
fn load_in_order(store: &mut SyntacticLayer, clauses: &[&str]) -> Vec<SentenceId> {
    let mut out = Vec::with_capacity(clauses.len());
    // Each clause needs its own file tag, unique across calls; reusing a tag
    // re-ingests as a replacement and retracts the earlier axiom from SInE.
    let base = store.source_files().len();
    for (i, clause) in clauses.iter().enumerate() {
        let before: HashSet<SentenceId> = store.root_sids().into_iter().collect();
        let errs = store.load_kif_assert(clause, &format!("test{}", base + i));
        assert!(errs.is_empty(), "load errors: {:?}", errs);
        let after: HashSet<SentenceId> = store.root_sids().into_iter().collect();
        let mut new_roots: Vec<SentenceId> = after.difference(&before).copied().collect();
        assert_eq!(
            new_roots.len(),
            1,
            "clause {i:?} produced {} roots",
            new_roots.len()
        );
        out.push(new_roots.pop().unwrap());
    }
    out
}

/// Loads a multi-clause KIF string (one clause per line) and returns root
/// sids in the order the clauses appear.
fn store_and_axioms(kif: &str) -> (SyntacticLayer, Vec<SentenceId>) {
    let mut store = SyntacticLayer::default();
    let clauses: Vec<&str> = kif
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let axioms = load_in_order(&mut store, &clauses);
    (store, axioms)
}

/// Builds the SInE index for `store` from `axioms`.
fn build_eager(store: &mut SyntacticLayer, axioms: &[SentenceId]) {
    for &sid in axioms {
        store.sine_add_axiom(sid);
    }
}

/// Asserts the D-relation of `store.sine` matches a from-scratch build
/// over the same axiom set.
fn assert_matches_from_scratch(store: &mut SyntacticLayer, axioms: &[SentenceId], tol: f32) {
    let pairs: Vec<(SentenceId, HashSet<SymbolId>)> = axioms
        .iter()
        .filter_map(|&sid| store.sine.symbols_of_axiom(sid).map(|s| (sid, s)))
        .collect();
    let scratch_idx = SineIndex::default();
    scratch_idx.rebuild_from(pairs);

    let store_axiom_count = store.sine.axiom_count();
    assert_eq!(store_axiom_count, scratch_idx.axiom_count(), "axiom count");

    for &sid in axioms {
        let store_syms = store.sine.symbols_of_axiom(sid);
        assert_eq!(
            store_syms,
            scratch_idx.symbols_of_axiom(sid),
            "symbols of axiom {} differ",
            sid,
        );
    }
    let all_syms: HashSet<SymbolId> = axioms
        .iter()
        .filter_map(|&sid| scratch_idx.symbols_of_axiom(sid))
        .flatten()
        .collect();
    for s in all_syms {
        let idx_triggered = store.select_axioms(&HashSet::from([s]), tol, Some(1), false);
        let scr_triggered = scratch_idx.select(&HashSet::from([s]), tol, Some(1), false);
        assert_eq!(
            idx_triggered, scr_triggered,
            "triggered axioms mismatch for symbol {} at tol {}",
            s, tol
        );
        let store_gen = store.sine.generality(s);
        assert_eq!(
            store_gen,
            scratch_idx.generality(s),
            "generality for symbol {} differs",
            s
        );
    }
}

#[test]
fn generality_counts_distinct_axiom_occurrences() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)\n\
             (subclass Dog Mammal)",
    );
    build_eager(&mut store, &axioms);

    let sub = store.sym_id("subclass").unwrap();
    let human = store.sym_id("Human").unwrap();
    let animal = store.sym_id("Animal").unwrap();
    let mammal = store.sym_id("Mammal").unwrap();
    let dog = store.sym_id("Dog").unwrap();

    assert_eq!(store.sine.generality(sub), 3);
    assert_eq!(store.sine.generality(human), 1);
    assert_eq!(store.sine.generality(animal), 2);
    assert_eq!(store.sine.generality(mammal), 2);
    assert_eq!(store.sine.generality(dog), 1);

    assert_eq!(store.axiom_sentences_of(sub).len(), 3);
    assert_eq!(store.axiom_sentences_of(human).len(), 1);
    assert_eq!(store.axiom_sentences_of(animal).len(), 2);
}

#[test]
fn trigger_relation_strict_picks_least_general() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)\n\
             (subclass Dog Mammal)",
    );
    build_eager(&mut store, &axioms);

    let sub = store.sym_id("subclass").unwrap();
    let human = store.sym_id("Human").unwrap();
    let animal = store.sym_id("Animal").unwrap();
    let mammal = store.sym_id("Mammal").unwrap();
    let dog = store.sym_id("Dog").unwrap();

    assert!(
        store
            .select_axioms(&HashSet::from([sub]), 1.0, Some(1), false)
            .is_empty(),
        "subclass should trigger nothing strict",
    );

    assert_eq!(
        store.select_axioms(&HashSet::from([human]), 1.0, Some(1), false),
        HashSet::from([axioms[0]])
    );
    assert_eq!(
        store.select_axioms(&HashSet::from([dog]), 1.0, Some(1), false),
        HashSet::from([axioms[2]])
    );
    assert_eq!(
        store.select_axioms(&HashSet::from([animal]), 1.0, Some(1), false),
        HashSet::from([axioms[1]])
    );
    assert_eq!(
        store.select_axioms(&HashSet::from([mammal]), 1.0, Some(1), false),
        HashSet::from([axioms[1]])
    );
}

#[test]
fn incremental_add_is_transitively_correct() {
    let kif = "(subclass Human Animal)\n\
                   (subclass Mammal Animal)\n\
                   (subclass Dog Mammal)\n\
                   (instance Rex Dog)";
    let (mut store, axioms) = store_and_axioms(kif);
    build_eager(&mut store, &axioms);
    assert_matches_from_scratch(&mut store, &axioms, 1.0);
}

#[test]
fn incremental_add_only_touches_affected_axioms() {
    let mut store = SyntacticLayer::default();
    let first_two = load_in_order(
        &mut store,
        &["(subclass Human Animal)", "(subclass Dog Mammal)"],
    );
    for &sid in &first_two {
        store.sine_add_axiom(sid);
    }

    let human = store.sym_id("Human").unwrap();
    let animal = store.sym_id("Animal").unwrap();
    let before_human = store.select_axioms(&HashSet::from([human]), 1.0, Some(1), false);
    let before_animal = store.select_axioms(&HashSet::from([animal]), 1.0, Some(1), false);

    let new_sid = load_in_order(&mut store, &["(instance Pi Constant)"])[0];
    store.sine_add_axiom(new_sid);

    assert_eq!(
        store.select_axioms(&HashSet::from([human]), 1.0, Some(1), false),
        before_human
    );
    assert_eq!(
        store.select_axioms(&HashSet::from([animal]), 1.0, Some(1), false),
        before_animal
    );

    assert!(store.sine.contains(new_sid));
    let pi = store.sym_id("Pi").unwrap();
    assert!(store
        .select_axioms(&HashSet::from([pi]), 1.0, Some(1), false)
        .contains(&new_sid));
}

#[test]
fn incremental_add_shifts_trigger_entries_for_shared_symbols() {
    let mut store = SyntacticLayer::default();
    let a0 = load_in_order(&mut store, &["(subclass Human Animal)"])[0];

    store.sine_add_axiom(a0);
    let human_id = store.sym_id("Human").unwrap();
    let animal_id = store.sym_id("Animal").unwrap();
    assert!(store
        .select_axioms(&HashSet::from([human_id]), 1.0, Some(1), false)
        .contains(&a0));
    assert!(store
        .select_axioms(&HashSet::from([animal_id]), 1.0, Some(1), false)
        .contains(&a0));

    let a1 = load_in_order(&mut store, &["(subclass Dog Animal)"])[0];
    store.sine_add_axiom(a1);

    assert!(
        store
            .select_axioms(&HashSet::from([human_id]), 1.0, Some(1), false)
            .contains(&a0),
        "Human should still trigger axiom 0",
    );
    assert!(
        !store
            .select_axioms(&HashSet::from([animal_id]), 1.0, Some(1), false)
            .contains(&a0),
        "Animal should no longer trigger axiom 0 after occ bump; \
             triggered={:?}",
        store.select_axioms(&HashSet::from([animal_id]), 1.0, Some(1), false),
    );
}

#[test]
fn remove_axiom_restores_pre_add_state() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)",
    );
    build_eager(&mut store, &axioms);
    let target = axioms[1];
    store.sine_remove_axiom(target);
    store.sine_add_axiom(target);
    assert_matches_from_scratch(&mut store, &axioms, 1.0);
}

#[test]
fn select_is_stateless_and_monotone_in_tolerance() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)\n\
             (subclass Dog Mammal)",
    );
    build_eager(&mut store, &axioms);

    let human = store.sym_id("Human").unwrap();
    let seed = HashSet::from([human]);

    let at_1 = store.select_axioms(&seed, 1.0, None, false);
    let at_2 = store.select_axioms(&seed, 2.0, None, false);
    let at_3 = store.select_axioms(&seed, 3.0, None, false);

    assert!(at_1.is_subset(&at_2), "t=1 result should be subset of t=2");
    assert!(at_2.is_subset(&at_3), "t=2 result should be subset of t=3");

    let at_1_again = store.select_axioms(&seed, 1.0, None, false);
    assert_eq!(at_1, at_1_again, "select must not mutate index state");
}

#[test]
fn threshold_correct_after_occ_bump() {
    let mut store = SyntacticLayer::default();
    let ax0 = load_in_order(&mut store, &["(instance Rex Dog)"])[0];
    store.sine_add_axiom(ax0);

    let rex = store.sym_id("Rex").unwrap();
    assert!(store
        .select_axioms(&HashSet::from([rex]), 1.0, Some(1), false)
        .contains(&ax0));

    let ax1 = load_in_order(&mut store, &["(instance Rex Cat)"])[0];
    store.sine_add_axiom(ax1);

    assert!(
        !store
            .select_axioms(&HashSet::from([rex]), 1.5, Some(1), false)
            .contains(&ax0),
        "ax0 should not be triggered by Rex at tolerance 1.5 after occ bump",
    );
    assert!(
        store
            .select_axioms(&HashSet::from([rex]), 2.0, Some(1), false)
            .contains(&ax0),
        "ax0 should be triggered by Rex at tolerance 2.0",
    );
}

#[test]
fn selection_reaches_transitive_axioms() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)\n\
             (subclass Dog Mammal)\n\
             (instance Rex Dog)",
    );
    build_eager(&mut store, &axioms);

    let dog_id = store.sym_id("Dog").unwrap();
    let seed: HashSet<SymbolId> = [dog_id].into_iter().collect();
    let selected = store.select_axioms(&seed, 1.0, None, false);

    let expected: HashSet<SentenceId> = [axioms[1], axioms[2]].into_iter().collect();
    assert_eq!(
        selected, expected,
        "got {:?}, expected {:?}",
        selected, expected
    );
}

#[test]
fn selection_respects_depth_limit() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)\n\
             (subclass Dog Mammal)\n\
             (instance Rex Dog)",
    );
    build_eager(&mut store, &axioms);
    let rex = store.sym_id("Rex").unwrap();
    let seed: HashSet<SymbolId> = [rex].into_iter().collect();
    let shallow = store.select_axioms(&seed, 1.0, Some(1), false);
    assert_eq!(shallow, HashSet::from([axioms[3]]));
}

#[test]
fn selection_empty_seed_yields_empty_result() {
    let (mut store, axioms) = store_and_axioms("(subclass Human Animal)");
    build_eager(&mut store, &axioms);
    assert!(store
        .select_axioms(&HashSet::new(), 1.2, None, false)
        .is_empty());
}

#[test]
fn add_axiom_tolerates_unknown_sid() {
    let (mut store, axioms) = store_and_axioms("(subclass Human Animal)");
    build_eager(&mut store, &axioms);
    store.sine_add_axiom(99_999_999);
    assert_eq!(store.sine.axiom_count(), 1);
}

#[test]
fn add_axiom_is_idempotent() {
    let (mut store, axioms) = store_and_axioms("(subclass Human Animal)");
    store.sine_add_axiom(axioms[0]);
    store.sine_add_axiom(axioms[0]);
    assert_eq!(store.sine.axiom_count(), 1);
}

#[test]
fn remove_unknown_sid_is_noop() {
    let (mut store, axioms) = store_and_axioms("(subclass Human Animal)");
    build_eager(&mut store, &axioms);
    let before = store.sine.axiom_count();
    store.sine_remove_axiom(99_999_999);
    assert_eq!(store.sine.axiom_count(), before);
}

#[test]
fn remove_then_readd_matches_from_scratch() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Dog Mammal)\n\
             (=> (instance ?X Dog) (instance ?X Animal))",
    );
    build_eager(&mut store, &axioms);
    store.sine_remove_axiom(axioms[1]);
    store.sine_add_axiom(axioms[1]);
    assert_matches_from_scratch(&mut store, &axioms, 1.2);
}

#[test]
fn remove_axiom_decrements_generality() {
    let (mut store, axioms) = store_and_axioms("(subclass Dog Mammal)\n(subclass Cat Mammal)");
    build_eager(&mut store, &axioms);
    let mammal = store.sym_id("Mammal").expect("Mammal interned");
    assert_eq!(store.sine.generality(mammal), 2);
    store.sine_remove_axiom(axioms[0]);
    assert_eq!(store.sine.generality(mammal), 1);
    assert!(!store.sine.contains(axioms[0]));
    assert!(store.sine.contains(axioms[1]));
}

#[test]
fn remove_axiom_unindexes_its_triggers() {
    let (mut store, axioms) = store_and_axioms("(subclass Dog Mammal)\n(subclass Cat Mammal)");
    build_eager(&mut store, &axioms);
    let dog = store.sym_id("Dog").expect("Dog interned");
    assert!(
        store
            .select_axioms(&HashSet::from([dog]), 1.0, Some(1), false)
            .contains(&axioms[0]),
        "Dog should trigger axiom 0 before removal",
    );
    store.sine_remove_axiom(axioms[0]);
    assert!(
        !store
            .select_axioms(&HashSet::from([dog]), 1.0, Some(1), false)
            .contains(&axioms[0]),
        "Dog must not trigger axiom 0 after removal",
    );
    assert!(store.sine.symbols_of_axiom(axioms[0]).is_none());
}

#[test]
fn remove_axiom_recomputes_affected_triggers() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Dog Mammal)\n\
             (subclass Mammal Animal)\n\
             (subclass Cat Mammal)\n\
             (subclass Animal Entity)",
    );
    build_eager(&mut store, &axioms);
    store.sine_remove_axiom(axioms[1]);
    let kept: Vec<_> = [axioms[0], axioms[2], axioms[3]].into_iter().collect();
    assert_matches_from_scratch(&mut store, &kept, 1.2);
}

#[test]
fn remove_is_idempotent() {
    let (mut store, axioms) = store_and_axioms("(subclass Human Animal)\n(subclass Dog Mammal)");
    build_eager(&mut store, &axioms);
    store.sine_remove_axiom(axioms[0]);
    store.sine_remove_axiom(axioms[0]);
    assert_eq!(store.sine.axiom_count(), 1);
    assert!(!store.sine.contains(axioms[0]));
}

#[test]
fn remove_axioms_batch_equivalent_to_singletons() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Dog Mammal)\n\
             (subclass Cat Mammal)\n\
             (subclass Mammal Animal)\n\
             (subclass Animal Entity)",
    );
    build_eager(&mut store, &axioms);
    store.sine_remove_axiom(axioms[0]);
    store.sine_remove_axiom(axioms[2]);
    let kept = [axioms[1], axioms[3]];
    assert_matches_from_scratch(&mut store, &kept, 1.2);

    let (mut store_b, axioms_b) = store_and_axioms(
        "(subclass Dog Mammal)\n\
             (subclass Cat Mammal)\n\
             (subclass Mammal Animal)\n\
             (subclass Animal Entity)",
    );
    build_eager(&mut store_b, &axioms_b);
    store_b.sine.remove_axioms([axioms_b[0], axioms_b[2]]);
    assert_matches_from_scratch(&mut store_b, &kept, 1.2);
}

#[test]
fn remove_axiom_bumps_stats_counter() {
    let (mut store, axioms) = store_and_axioms("(subclass Dog Mammal)");
    build_eager(&mut store, &axioms);
    let _ = store.sine.take_stats();
    store.sine_remove_axiom(axioms[0]);
    let s = store.sine.take_stats();
    assert_eq!(s.removes, 1, "removes counter must tick: {:?}", s);
}

#[test]
fn add_axioms_bulk_matches_incremental() {
    let mut src = String::new();
    for i in 0..60 {
        src.push_str(&format!("(subclass Class{} Entity)\n", i));
    }
    let (mut store, axioms) = store_and_axioms(&src);
    store.sine_add_axioms(axioms.iter().copied());
    assert_matches_from_scratch(&mut store, &axioms, 1.0);

    let stats = store.sine.take_stats();
    assert!(
        stats.bulk_rebuilds >= 1,
        "expected bulk rebuild for 60-axiom batch, got {:?}",
        stats
    );
}

#[test]
fn add_axioms_small_batch_takes_incremental_path() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)\n\
             (subclass Dog Mammal)\n\
             (subclass Cat Mammal)\n\
             (instance Rex Dog)\n\
             (instance Whiskers Cat)",
    );
    store.sine_add_axioms(axioms[..4].iter().copied());
    let _ = store.sine.take_stats();

    store.sine_add_axioms(axioms[4..].iter().copied());
    let stats = store.sine.take_stats();
    assert_eq!(
        stats.bulk_rebuilds, 0,
        "small follow-up batch should NOT trigger a bulk rebuild"
    );
    assert!(
        stats.calls >= 2,
        "incremental add_axiom should have been called at least twice: {:?}",
        stats
    );

    assert_matches_from_scratch(&mut store, &axioms, 1.0);
}

#[test]
fn add_axioms_large_followup_batch_triggers_rebuild() {
    let mut src = String::new();
    src.push_str("(subclass Human Animal)\n");
    src.push_str("(subclass Mammal Animal)\n");
    src.push_str("(subclass Dog Mammal)\n");
    src.push_str("(subclass Cat Mammal)\n");
    src.push_str("(instance Rex Dog)\n");
    for i in 0..80 {
        src.push_str(&format!("(subclass Class{} Entity)\n", i));
    }
    let (mut store, axioms) = store_and_axioms(&src);
    let (first5, rest): (Vec<_>, Vec<_>) = axioms.iter().enumerate().partition(|(i, _)| *i < 5);
    let first5: Vec<SentenceId> = first5.into_iter().map(|(_, sid)| *sid).collect();
    let rest: Vec<SentenceId> = rest.into_iter().map(|(_, sid)| *sid).collect();

    store.sine_add_axioms(first5.iter().copied());
    let _ = store.sine.take_stats();

    store.sine_add_axioms(rest.iter().copied());
    let stats = store.sine.take_stats();
    assert!(
        stats.bulk_rebuilds >= 1,
        "80-axiom batch over 5 existing should rebuild, got {:?}",
        stats
    );

    assert_matches_from_scratch(&mut store, &axioms, 1.2);
}

#[test]
fn add_axioms_empty_batch_is_noop() {
    let (mut store, axioms) = store_and_axioms("(subclass Human Animal)");
    store.sine_add_axioms(axioms.iter().copied());
    let before = store.sine.axiom_count();
    let empty: Vec<SentenceId> = Vec::new();
    store.sine_add_axioms(empty);
    assert_eq!(store.sine.axiom_count(), before);
}

#[test]
fn occ_bump_correctly_updates_thresholds() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)\n\
             (subclass Dog Mammal)\n\
             (subclass Bird Animal)",
    );
    store.sine_add_axioms(axioms[..1].iter().copied());
    let _ = store.sine.take_stats();
    for &sid in &axioms[1..] {
        store.sine_add_axiom(sid);
    }
    assert_matches_from_scratch(&mut store, &axioms, 1.2);
}

#[test]
fn remove_axiom_occ_decrease_restores_trigger() {
    let mut store = SyntacticLayer::default();
    let axioms = load_in_order(
        &mut store,
        &["(subclass Human Animal)", "(subclass Dog Animal)"],
    );
    let ax0 = axioms[0];
    let ax1 = axioms[1];

    store.sine_add_axiom(ax0);
    store.sine_add_axiom(ax1);

    let animal = store.sym_id("Animal").unwrap();

    assert!(!store
        .select_axioms(&HashSet::from([animal]), 1.0, Some(1), false)
        .contains(&ax0));

    store.sine_remove_axiom(ax1);
    assert!(
        store
            .select_axioms(&HashSet::from([animal]), 1.0, Some(1), false)
            .contains(&ax0),
        "Animal should trigger ax0 again after occ decrements back to 1",
    );
}

#[test]
fn g_min_cache_matches_manual_computation_after_bulk() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)\n\
             (subclass Dog Mammal)",
    );
    store.sine_add_axioms(axioms.iter().copied());

    for &sid in &axioms {
        let syms = store.sine.symbols_of_axiom(sid).unwrap();
        let min_actual = syms
            .iter()
            .map(|&s| store.sine.generality(s))
            .min()
            .unwrap();
        let threshold = min_actual as f32;
        for s in syms {
            let g = store.sine.generality(s);
            let is_trigger = store
                .select_axioms(&HashSet::from([s]), 1.0, Some(1), false)
                .contains(&sid);
            assert_eq!(
                g <= threshold as usize,
                is_trigger,
                "sid={} sym={} generality={} threshold={} triggered={}",
                sid,
                s,
                g,
                threshold,
                is_trigger
            );
        }
    }
}

#[test]
fn sym_to_owned_is_empty_for_high_occ_symbol() {
    let mut src = String::new();
    for i in 0..20 {
        src.push_str(&format!("(subclass Class{i} Entity)\n"));
    }
    let (mut store, axioms) = store_and_axioms(&src);
    build_eager(&mut store, &axioms);

    let sub = store.sym_id("subclass").unwrap();
    let owned_count = store
        .sine
        .cache()
        .side()
        .owned
        .get(&sub)
        .map_or(0, |s| s.len());
    assert_eq!(
        owned_count, 0,
        "high-occ symbol 'subclass' should not own g_min for any axiom"
    );
}

// -- Auto-tolerance / budget selection -----------------------------------

/// The 4-axiom taxonomy used by the auto-tolerance tests, seeded from
/// `Rex`.  occ: subclass=3, Animal=2, Mammal=2, Dog=2, Human=1,
/// instance=1, Rex=1.  g_min: a0=1, a1=2, a2=2, a3=1.  Selecting from
/// `Rex` yields {a1,a2,a3} at t=1.0 and gains a0 (the `Human` axiom) at
/// t=2.0; the activation breakpoints are 1.5, 2.0, 3.0.
fn rex_kb() -> (SyntacticLayer, Vec<SentenceId>, SymbolId) {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Human Animal)\n\
             (subclass Mammal Animal)\n\
             (subclass Dog Mammal)\n\
             (instance Rex Dog)",
    );
    build_eager(&mut store, &axioms);
    let rex = store.sym_id("Rex").unwrap();
    (store, axioms, rex)
}

#[test]
fn tolerance_breakpoints_are_sorted_distinct_and_exact() {
    let (store, _axioms, rex) = rex_kb();
    let seed = HashSet::from([rex]);
    let bps = store
        .sine
        .tolerance_breakpoints(&seed, None, false, MAX_AUTO_TOLERANCE);
    assert_eq!(
        bps,
        vec![1.5, 2.0, 3.0],
        "unexpected breakpoints: {:?}",
        bps
    );
    assert!(bps.windows(2).all(|w| w[0] < w[1]));
    assert!(bps.iter().all(|&t| t > 1.0));
}

#[test]
fn within_budget_finds_largest_tolerance_under_cap() {
    let (store, axioms, rex) = rex_kb();
    let seed = HashSet::from([rex]);

    // Budget 3: the floor set {a1,a2,a3} fills it; a0 enters at t=2.0 and
    // would overrun.  Binary search returns the *largest* tolerance still
    // in budget — anywhere in [1.5, 2.0) — with the 3-axiom set.
    let (t, set) = store.sine.select_within_budget(&seed, 3, None, false);
    assert_eq!(set.len(), 3);
    assert!((1.5..2.0).contains(&t), "tolerance {} not in [1.5, 2.0)", t);
    let expected: HashSet<SentenceId> = [axioms[1], axioms[2], axioms[3]].into_iter().collect();
    assert_eq!(set, expected);
}

#[test]
fn within_budget_returns_floor_when_floor_overruns() {
    let (store, _axioms, rex) = rex_kb();
    let seed = HashSet::from([rex]);
    // Budget 2 < floor size 3: nothing smaller exists, so the strict
    // floor (t=1.0) is returned even though it exceeds the budget.
    let (t, set) = store.sine.select_within_budget(&seed, 2, None, false);
    assert_eq!(t, 1.0);
    assert_eq!(set.len(), 3);
}

#[test]
fn within_budget_large_reaches_fixed_point() {
    let (store, axioms, rex) = rex_kb();
    let seed = HashSet::from([rex]);
    let (_t, set) = store.sine.select_within_budget(&seed, 10_000, None, false);
    // All four axioms are reachable from Rex at the fixed point.
    let all: HashSet<SentenceId> = axioms.iter().copied().collect();
    assert_eq!(set, all);
}

#[test]
fn within_budget_result_matches_fixed_select_at_chosen_tolerance() {
    let (store, _axioms, rex) = rex_kb();
    let seed = HashSet::from([rex]);
    for budget in [1usize, 2, 3, 4, 100] {
        let (t, set) = store.sine.select_within_budget(&seed, budget, None, false);
        let direct = store.sine.select(&seed, t, None, false);
        assert_eq!(
            set, direct,
            "budget {} -> tolerance {} mismatch vs direct select",
            budget, t
        );
    }
}

#[test]
fn select_capped_aborts_and_flags_over_budget() {
    let (store, _axioms, rex) = rex_kb();
    let seed = HashSet::from([rex]);
    // At a high tolerance Rex reaches all 4 axioms; cap=2 must abort with
    // over=true and a partial set of at most cap+1.
    let (set, over) = store
        .sine
        .select_capped(&seed, MAX_AUTO_TOLERANCE, None, false, 2);
    assert!(over, "cap=2 should be exceeded reaching 4 axioms");
    assert!(
        set.len() <= 3,
        "partial set should stop near the cap, got {}",
        set.len()
    );
    // With a cap at/above the full reachable size, over is false and the
    // set is complete.
    let (set_full, over_full) =
        store
            .sine
            .select_capped(&seed, MAX_AUTO_TOLERANCE, None, false, 100);
    assert!(!over_full);
    assert_eq!(set_full.len(), 4);
}

#[test]
fn within_budget_is_monotone_in_budget() {
    let (store, _axioms, rex) = rex_kb();
    let seed = HashSet::from([rex]);
    let mut prev: Option<HashSet<SentenceId>> = None;
    for budget in [1usize, 2, 3, 4, 5, 100] {
        let (_t, set) = store.sine.select_within_budget(&seed, budget, None, false);
        if let Some(p) = &prev {
            assert!(
                p.is_subset(&set),
                "larger budget must yield a superset (budget {})",
                budget
            );
        }
        prev = Some(set);
    }
}

// -- Pinned-owner selection ---------------------------------------------------

fn sym(store: &SyntacticLayer, name: &str) -> SymbolId {
    store.sym_id(name).unwrap()
}

fn select(
    store: &SyntacticLayer,
    seed: &[SymbolId],
    depth: Option<usize>,
    pinned: bool,
) -> HashSet<SentenceId> {
    store.select_axioms(&seed.iter().copied().collect(), 1.0, depth, pinned)
}

/// `Animal` is rarer than `Dog` (one occurrence against four), so by
/// generality alone `Animal` owns `(subclass Dog Animal)`.
const RARE_PARENT: &str = "(subclass Dog Animal)\n\
                           (instance Rex Dog)\n\
                           (instance Fido Dog)\n\
                           (instance Spot Dog)";

#[test]
fn pinned_child_owns_edge_when_parent_is_rarer() {
    let (mut store, axioms) = store_and_axioms(RARE_PARENT);
    build_eager(&mut store, &axioms);
    let dog = sym(&store, "Dog");
    let animal = sym(&store, "Animal");

    assert!(select(&store, &[dog], Some(1), false).is_empty());
    assert_eq!(
        select(&store, &[animal], Some(1), false),
        HashSet::from([axioms[0]])
    );

    assert_eq!(
        select(&store, &[dog], Some(1), true),
        HashSet::from([axioms[0]]),
        "the child owns its edge at any generality",
    );
    assert!(
        select(&store, &[animal], Some(1), true).is_empty(),
        "the parent no longer triggers its subclasses' edges",
    );
}

#[test]
fn pinned_instance_fact_is_owned_by_the_instance() {
    let (mut store, axioms) = store_and_axioms(RARE_PARENT);
    build_eager(&mut store, &axioms);
    let rex = sym(&store, "Rex");
    let dog = sym(&store, "Dog");
    assert_eq!(store.sine.pinned_of(axioms[1]).map(|p| p.owner), Some(rex));
    assert_ne!(store.sine.pinned_of(axioms[1]).map(|p| p.owner), Some(dog));
    assert!(select(&store, &[rex], Some(1), true).contains(&axioms[1]));
}

#[test]
fn pinned_superclass_chain_ignores_depth_limit() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Poodle Dog)\n\
         (subclass Dog Mammal)\n\
         (subclass Mammal Animal)\n\
         (subclass Animal Entity)",
    );
    build_eager(&mut store, &axioms);
    let poodle = sym(&store, "Poodle");

    let all: HashSet<SentenceId> = axioms.iter().copied().collect();
    assert_eq!(select(&store, &[poodle], Some(1), true), all);
    assert_ne!(select(&store, &[poodle], Some(1), false), all);
    assert!(
        select(&store, &[poodle], Some(0), true).is_empty(),
        "Some(0) still performs no expansion",
    );
}

#[test]
fn pinned_domain_is_owned_by_the_relation_and_brings_its_class_chain() {
    let (mut store, axioms) = store_and_axioms(
        "(domain color 2 Object)\n\
         (subclass Object Physical)\n\
         (subclass Physical Entity)\n\
         (color Sky Blue)\n\
         (color Grass Green)\n\
         (color Snow White)",
    );
    build_eager(&mut store, &axioms);
    let color = sym(&store, "color");
    let object = sym(&store, "Object");

    assert!(select(&store, &[color], Some(1), false).is_empty());

    let chain: HashSet<SentenceId> = axioms[..3].iter().copied().collect();
    assert_eq!(
        select(&store, &[color], Some(1), true),
        chain,
        "domain axiom plus the class's superclass chain, not the color facts",
    );
    assert!(
        !select(&store, &[object], Some(1), true).contains(&axioms[0]),
        "a class does not trigger the signature declarations that mention it",
    );
}

#[test]
fn pinned_range_and_subclass_signature_forms_are_pinned() {
    let (mut store, axioms) = store_and_axioms(
        "(range father Man)\n\
         (domainSubclass subclassOf 1 Class)\n\
         (rangeSubclass subclassOf Class)",
    );
    build_eager(&mut store, &axioms);
    for (&sid, rel) in axioms.iter().zip(["father", "subclassOf", "subclassOf"]) {
        let owner = sym(&store, rel);
        assert_eq!(store.pinned_of(sid).map(|p| p.owner), Some(owner));
        assert_eq!(store.sine.pinned_of(sid).map(|p| p.owner), Some(owner));
    }
}

#[test]
fn only_ground_pinned_facts_with_a_symbol_owner_are_pinned() {
    let (store, axioms) = store_and_axioms(
        "(attribute Rex Loyal)\n\
         (subclass ?X Animal)\n\
         (=> (instance ?X Dog) (instance ?X Animal))\n\
         (subclass Dog Animal)",
    );
    assert_eq!(
        store.pinned_of(axioms[0]).map(|p| p.owner),
        None,
        "unpinned head"
    );
    assert_eq!(
        store.pinned_of(axioms[1]).map(|p| p.owner),
        None,
        "variable owner"
    );
    assert_eq!(
        store.pinned_of(axioms[2]).map(|p| p.owner),
        None,
        "rule, not a fact"
    );
    assert_eq!(
        store.pinned_of(axioms[3]).map(|p| p.owner),
        Some(sym(&store, "Dog"))
    );
}

#[test]
fn pinned_selection_is_monotone_in_tolerance() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Dog Animal)\n\
         (subclass Animal Entity)\n\
         (instance Rex Dog)\n\
         (=> (instance ?X Dog) (attribute ?X Loyal))\n\
         (domain owns 1 Human)\n\
         (subclass Human Animal)",
    );
    build_eager(&mut store, &axioms);
    let seed: HashSet<SymbolId> = [sym(&store, "Rex"), sym(&store, "owns")].into();
    let mut prev: HashSet<SentenceId> = HashSet::new();
    for tol in [1.0, 1.5, 2.0, 4.0, 16.0, 64.0] {
        let cur = store.select_axioms(&seed, tol, None, true);
        assert!(prev.is_subset(&cur), "selection shrank at tolerance {tol}");
        prev = cur;
    }
}

#[test]
fn pinned_budget_search_keeps_the_chain() {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Poodle Dog)\n\
         (subclass Dog Animal)\n\
         (subclass Animal Entity)",
    );
    build_eager(&mut store, &axioms);
    let seed: HashSet<SymbolId> = [sym(&store, "Poodle")].into();
    let (_t, sel) = store.select_axioms_within_budget(&seed, Budget::all(10), Some(1), true);
    assert_eq!(sel, axioms.iter().copied().collect::<HashSet<_>>());
}

#[test]
fn pins_follow_removal_and_rebuild() {
    let (mut store, axioms) = store_and_axioms(RARE_PARENT);
    build_eager(&mut store, &axioms);
    let dog = sym(&store, "Dog");
    assert_eq!(store.sine.pinned_of(axioms[0]).map(|p| p.owner), Some(dog));

    store.sine_rebuild();
    assert_eq!(
        store.sine.pinned_of(axioms[0]).map(|p| p.owner),
        Some(dog),
        "rebuild re-registers pins",
    );

    store.sine_remove_axiom(axioms[0]);
    assert_eq!(store.sine.pinned_of(axioms[0]).map(|p| p.owner), None);
    assert!(select(&store, &[dog], Some(1), true).is_empty());
}

#[test]
fn pins_survive_the_bulk_rebuild_path() {
    let clauses: Vec<String> = (0..80).map(|i| format!("(instance Pup{i} Dog)")).collect();
    let mut kif = clauses.join("\n");
    kif.push_str("\n(subclass Dog Animal)");
    let (mut store, axioms) = store_and_axioms(&kif);
    store.sine_add_axioms(axioms.iter().copied());
    let dog = sym(&store, "Dog");
    let edge = *axioms.last().unwrap();
    assert_eq!(store.sine.pinned_of(edge).map(|p| p.owner), Some(dog));
    assert_eq!(select(&store, &[dog], Some(1), true), HashSet::from([edge]));
}

#[test]
fn pinned_relation_groups_are_the_configured_symbols() {
    use super::pins::{always_pinned_by_head, SIGNATURE_PINS, TAXONOMY_PINS};
    use crate::semantics::consts::*;
    let by_head = always_pinned_by_head();
    assert_eq!(
        by_head.len(),
        TAXONOMY_PINS.len() + SIGNATURE_PINS.len(),
        "heads are unique across the groups",
    );
    for s in [
        &SUBCLASS_RELATION,
        &INSTANCE_RELATION,
        &SUBRELATION_RELATION,
        &SUBATTRIBUTE_RELATION,
    ] {
        assert!(TAXONOMY_PINS.iter().any(|p| p.relation.id() == s.id()));
    }
    for s in [
        &DOMAIN_RELATION,
        &DOMAIN_SUBCLASS_RELATION,
        &RANGE_RELATION,
        &RANGE_SUB_REL_CLASS,
    ] {
        assert!(SIGNATURE_PINS.iter().any(|p| p.relation.id() == s.id()));
    }
    for pin in by_head.values() {
        assert_eq!(pin.owner_arg, 1);
        assert!(pin.depth_exempt);
    }
}

#[test]
fn pinned_relation_owner_arg_selects_the_owning_element() {
    use super::pins::PinnedRelation;
    use crate::semantics::consts::SUBCLASS_RELATION;
    let (store, axioms) = store_and_axioms("(subclass Dog Animal)\n(instance Rex Dog)");
    let sentence = |i: usize| store.sentence(axioms[i]).unwrap();

    let first = PinnedRelation::new(&SUBCLASS_RELATION, 1, true);
    let second = PinnedRelation::new(&SUBCLASS_RELATION, 2, true);
    let third = PinnedRelation::new(&SUBCLASS_RELATION, 3, true);
    assert_eq!(first.owner_of(&sentence(0)), Some(sym(&store, "Dog")));
    assert_eq!(second.owner_of(&sentence(0)), Some(sym(&store, "Animal")));
    assert_eq!(third.owner_of(&sentence(0)), None, "no such argument");
    assert_eq!(first.owner_of(&sentence(1)), None, "different head");
}

/// Re-pins the `Poodle -> Dog -> Animal -> Entity` edges with the given
/// exemption flag and selects from `Poodle` at depth one.
fn chain_at_depth_one(depth_exempt: bool) -> (HashSet<SentenceId>, Vec<SentenceId>) {
    let (mut store, axioms) = store_and_axioms(
        "(subclass Poodle Dog)\n\
         (subclass Dog Animal)\n\
         (subclass Animal Entity)",
    );
    build_eager(&mut store, &axioms);
    for &sid in &axioms {
        let owner = store.pinned_of(sid).unwrap().owner;
        store.sine.pin(
            sid,
            super::Pin {
                owner,
                depth_exempt,
            },
        );
    }
    let poodle = sym(&store, "Poodle");
    (select(&store, &[poodle], Some(1), true), axioms)
}

#[test]
fn depth_exempt_pin_follows_the_chain_past_the_depth_limit() {
    let (selected, axioms) = chain_at_depth_one(true);
    assert_eq!(selected, axioms.iter().copied().collect());
}

#[test]
fn non_exempt_pin_takes_an_ordinary_wave_per_hop() {
    let (selected, axioms) = chain_at_depth_one(false);
    assert_eq!(
        selected,
        HashSet::from([axioms[0]]),
        "only the seed's own pinned edge fits in one wave",
    );
}

// -- Depth as a budget fallback -----------------------------------------------

const LONG_CHAIN: &str = "(subclass A B)\n(subclass B C)\n(subclass C D)\n\
                          (subclass D E)\n(subclass E F)\n(subclass F G)";

fn chain_budget(
    budget: usize,
    depth_limit: Option<usize>,
    pinned: bool,
) -> (f32, HashSet<SentenceId>, Vec<SentenceId>) {
    let (mut store, axioms) = store_and_axioms(LONG_CHAIN);
    build_eager(&mut store, &axioms);
    let seed: HashSet<SymbolId> = [sym(&store, "A")].into();
    let (t, sel) =
        store.select_axioms_within_budget(&seed, Budget::all(budget), depth_limit, pinned);
    (t, sel, axioms)
}

#[test]
fn pinned_budget_truncates_the_chain_by_depth_when_tolerance_cannot_help() {
    let (t, sel, axioms) = chain_budget(3, None, true);
    assert_eq!(t, 1.0);
    assert_eq!(
        sel,
        axioms[..3].iter().copied().collect(),
        "the three edges nearest the seed",
    );
}

#[test]
fn pinned_budget_keeps_the_whole_chain_when_it_fits() {
    let (_t, sel, axioms) = chain_budget(10, None, true);
    assert_eq!(sel, axioms.iter().copied().collect());
}

#[test]
fn explicit_depth_limit_is_the_ceiling_of_the_budget_search() {
    let (_t, sel, axioms) = chain_budget(3, Some(2), true);
    assert_eq!(sel, axioms[..2].iter().copied().collect());
}

#[test]
fn unpinned_budget_still_returns_the_overrunning_floor() {
    let (mut store, axioms) = store_and_axioms(LONG_CHAIN);
    build_eager(&mut store, &axioms);
    let seed: HashSet<SymbolId> = [sym(&store, "A")].into();
    let floor = store.select_axioms(&seed, 1.0, None, false);
    let (_t, sel) = store.select_axioms_within_budget(&seed, Budget::all(1), None, false);
    assert_eq!(sel, floor);
}

#[test]
fn pinned_budget_returns_one_wave_when_even_that_overruns() {
    let (mut store, axioms) =
        store_and_axioms("(subclass A B1)\n(subclass A B2)\n(subclass A B3)\n(subclass B1 C)");
    build_eager(&mut store, &axioms);
    let seed: HashSet<SymbolId> = [sym(&store, "A")].into();
    let (_t, sel) = store.select_axioms_within_budget(&seed, Budget::all(2), None, true);
    assert_eq!(sel, axioms[..3].iter().copied().collect());
}

const HIGHER_ORDER: &str = "(equal (?F ?X) (AssignmentFn ?F ?X))\n\
                            (=> (and (range ?F ?C) (equal (AssignmentFn ?F ?X) ?V)) (instance ?V ?C))\n\
                            (forall (?X) (=> (instance ?X Dog) (instance ?X Animal)))\n\
                            (instance Rex Dog)\n\
                            (range FooFn Dog)\n\
                            (range BarFn Dog)\n\
                            (range BazFn Dog)";

#[test]
fn variable_headed_axioms_are_higher_order_but_quantifier_lists_are_not() {
    let (store, axioms) = store_and_axioms(HIGHER_ORDER);
    assert!(store.sentence_has_variable_head(axioms[0]));
    assert!(!store.sentence_has_variable_head(axioms[1]));
    assert!(
        !store.sentence_has_variable_head(axioms[2]),
        "a quantifier's variable list is not a variable head",
    );
    assert!(!store.sentence_has_variable_head(axioms[3]));
}

#[test]
fn pinned_selection_seeds_higher_order_axioms_and_their_symbols() {
    let (mut store, axioms) = store_and_axioms(HIGHER_ORDER);
    build_eager(&mut store, &axioms);
    let rex = sym(&store, "Rex");
    let unpinned = select(&store, &[rex], None, false);
    assert!(!unpinned.contains(&axioms[0]));
    let pinned = select(&store, &[rex], None, true);
    assert!(
        pinned.contains(&axioms[0]),
        "the bridge seeds every selection"
    );
    assert!(
        pinned.contains(&axioms[1]),
        "its AssignmentFn joins the fan-out and triggers the range rule",
    );
}

#[test]
fn higher_order_marks_follow_removal_and_rebuild() {
    let (mut store, axioms) = store_and_axioms(HIGHER_ORDER);
    build_eager(&mut store, &axioms);
    let rex = sym(&store, "Rex");
    store.sine_rebuild();
    assert!(select(&store, &[rex], None, true).contains(&axioms[0]));
    store.sine_remove_axiom(axioms[0]);
    assert!(!select(&store, &[rex], None, true).contains(&axioms[0]));
}

/// The bulk rebuild orders each trigger list once at the end; the result must
/// be the list a sorted insert per trigger, in caller order, would have built.
#[test]
fn bulk_rebuild_orders_triggers_like_per_trigger_sorted_inserts() {
    const HUB: SymbolId = 1;
    const PAIR: SymbolId = 2;
    // Every axiom mentions HUB.  Odd sids add a unique symbol (g_min 1), sids
    // divisible by 4 add PAIR (g_min = occ(PAIR)), the rest only HUB.
    let pairs: Vec<(SentenceId, HashSet<SymbolId>)> = (1..=40u64)
        .map(|sid| {
            let mut syms = HashSet::from([HUB]);
            if sid % 2 == 1 {
                syms.insert(1000 + sid);
            } else if sid % 4 == 0 {
                syms.insert(PAIR);
            }
            (sid, syms)
        })
        .collect();

    let idx = SineIndex::default();
    idx.rebuild_from(pairs.clone());

    let mut expected: Vec<(usize, SentenceId)> = Vec::new();
    for (sid, _) in &pairs {
        let g_min = idx.axiom(*sid).expect("indexed").g_min;
        let pos = expected.partition_point(|&(gm, _)| gm > g_min);
        expected.insert(pos, (g_min, *sid));
    }
    assert_eq!(*idx.axioms_of_symbol(HUB), expected);
    assert!(expected.windows(2).all(|w| w[0].0 >= w[1].0));
    assert_eq!(
        expected.iter().map(|e| e.0).collect::<HashSet<_>>().len(),
        3,
        "the fixture exercises three distinct g_min values"
    );
}

/// A deterministic axiom set over a hub symbol, a few shared symbols of
/// differing generality, and per-axiom unique symbols.
fn fixture_pairs(sids: std::ops::RangeInclusive<u64>) -> Vec<(SentenceId, HashSet<SymbolId>)> {
    sids.map(|sid| {
        let mut syms = HashSet::from([1, 10 + sid % 7]);
        if sid % 3 == 0 {
            syms.insert(100 + sid % 11);
        }
        if sid % 5 != 0 {
            syms.insert(10_000 + sid);
        }
        (sid, syms)
    })
    .collect()
}

/// Asserts `idx` holds exactly what a from-scratch build over `pairs` holds.
/// Trigger lists are compared as sets: only the order among equal g_min
/// entries depends on the route taken.
fn assert_same_as_fresh(idx: &SineIndex, pairs: &[(SentenceId, HashSet<SymbolId>)]) {
    let fresh = SineIndex::default();
    fresh.rebuild_from(pairs.to_vec());
    assert_eq!(idx.axiom_count(), fresh.axiom_count());
    assert_eq!(idx.axiom_sids(), fresh.axiom_sids());
    let mut syms: HashSet<SymbolId> = HashSet::new();
    for (sid, of) in pairs {
        let (got, want) = (idx.axiom(*sid), fresh.axiom(*sid));
        assert_eq!(
            got.as_ref().map(|e| (&e.syms, e.g_min)),
            want.as_ref().map(|e| (&e.syms, e.g_min)),
            "axiom {sid}"
        );
        syms.extend(of);
    }
    for s in syms {
        assert_eq!(idx.generality(s), fresh.generality(s), "occ of {s}");
        let got = idx.axioms_of_symbol(s);
        assert!(
            got.windows(2).all(|w| w[0].0 >= w[1].0),
            "triggers of {s} out of order"
        );
        let as_set = |list: &Triggers| list.iter().copied().collect::<HashSet<_>>();
        assert_eq!(
            got.len(),
            fresh.axioms_of_symbol(s).len(),
            "triggers of {s}"
        );
        assert_eq!(as_set(&got), as_set(&fresh.axioms_of_symbol(s)));
        let owned = |i: &SineIndex| i.cache().side().owned.get(&s).unwrap_or_default();
        assert_eq!(owned(idx), owned(&fresh), "axioms owned by {s}");
    }
}

#[test]
fn a_deferred_batch_folds_into_a_populated_index_like_a_fresh_build() {
    let all = fixture_pairs(1..=400);
    let idx = SineIndex::default();
    idx.rebuild_from(all[..150].to_vec());
    let _ = idx.take_stats();

    idx.defer_axioms(all[150..].iter().cloned());
    assert!(idx.has_pending());
    assert_eq!(
        idx.axiom_count(),
        150,
        "deferred axioms are not indexed yet"
    );
    idx.current(|idx| assert_eq!(idx.axiom_count(), 400));
    assert_eq!(idx.take_stats().bulk_rebuilds, 1, "one bulk addition");
    assert_same_as_fresh(&idx, &all);
}

#[test]
fn a_bulk_addition_skips_axioms_already_indexed_and_repeats() {
    let all = fixture_pairs(1..=200);
    let idx = SineIndex::default();
    idx.rebuild_from(all[..120].to_vec());
    let mut batch = all[100..].to_vec();
    batch.extend(all[150..180].iter().cloned());
    idx.defer_axioms(batch);
    idx.flush_pending();
    assert_same_as_fresh(&idx, &all);
}

#[test]
fn small_additions_and_removals_keep_the_index_equal_to_a_fresh_build() {
    let all = fixture_pairs(1..=120);
    let idx = SineIndex::default();
    idx.rebuild_from(all[..80].to_vec());
    for (sid, syms) in &all[80..] {
        idx.add_axiom(*sid, syms.clone());
    }
    assert_same_as_fresh(&idx, &all);

    let (gone, kept): (Vec<_>, Vec<_>) = all.iter().cloned().partition(|(sid, _)| sid % 4 == 1);
    idx.remove_axioms(gone.iter().map(|(sid, _)| *sid));
    assert_same_as_fresh(&idx, &kept);
    idx.remove_axioms(kept.iter().map(|(sid, _)| *sid));
    assert_same_as_fresh(&idx, &[]);
    assert_eq!(idx.generality(1), 0);
}

#[test]
fn a_pin_registered_before_its_deferred_axiom_is_kept_when_it_is_indexed() {
    let all = fixture_pairs(1..=60);
    let idx = SineIndex::default();
    let pin = Pin {
        owner: 1,
        depth_exempt: true,
    };
    idx.defer_axioms(all.clone());
    idx.pin(7, pin);
    assert!(!idx.contains(7), "a pin alone does not index the axiom");
    assert_eq!(idx.axiom_sids(), Vec::<SentenceId>::new());
    idx.flush_pending();
    assert!(idx.contains(7));
    assert_eq!(idx.pinned_of(7), Some(pin));
    assert_eq!(*idx.pinned_by(1), vec![7]);
    idx.remove_axiom(7);
    assert_eq!(idx.pinned_of(7), None);
    assert!(idx.pinned_by(1).is_empty());
}

#[test]
fn a_trigger_list_absorbs_arrivals_like_one_insert_each() {
    use crate::cache::Members;
    let base: Triggers = std::sync::Arc::new(vec![(5, 1), (3, 2), (3, 3), (1, 4)]);
    let arrivals = [(3, 10), (9, 11), (1, 12), (3, 13), (5, 14)];

    let mut one_by_one = base.clone();
    let mut gathered = Triggers::default();
    for arrival in arrivals {
        one_by_one.insert_member(arrival);
        gathered.insert_member(arrival);
    }
    let mut at_once = base.clone();
    at_once.absorb(&gathered);
    assert_eq!(at_once, one_by_one);
    assert_eq!(
        *at_once,
        vec![
            (9, 11),
            (5, 14),
            (5, 1),
            (3, 13),
            (3, 10),
            (3, 2),
            (3, 3),
            (1, 12),
            (1, 4)
        ]
    );

    at_once.shed(&std::sync::Arc::new(vec![(3, 10), (5, 1), (7, 99)]));
    one_by_one.remove_member(&(3, 10));
    one_by_one.remove_member(&(5, 1));
    one_by_one.remove_member(&(7, 99));
    assert_eq!(at_once, one_by_one);
}

// -- Over-budget fallback: filling the budget ---------------------------------

/// A synthetic index over `(sid, symbols)` pairs, with `pins` registered.
fn index_of(pairs: &[(SentenceId, &[SymbolId])], pins: &[(SentenceId, SymbolId)]) -> SineIndex {
    let idx = SineIndex::default();
    idx.rebuild_from(
        pairs
            .iter()
            .map(|(sid, syms)| (*sid, syms.iter().copied().collect::<HashSet<_>>())),
    );
    for &(sid, owner) in pins {
        idx.pin(
            sid,
            Pin {
                owner,
                depth_exempt: true,
            },
        );
    }
    idx
}

/// Seed `1` triggers 10 and 11 (reaching `2` and `3`); the rare `2`
/// (three occurrences) triggers 20 and 21, the commoner `3` (five) triggers
/// 30..=33.  `9` is in every deep axiom and triggers nothing.
const TWO_WAVES: &[(SentenceId, &[SymbolId])] = &[
    (10, &[1, 2]),
    (11, &[1, 3]),
    (20, &[2, 9]),
    (21, &[2, 9]),
    (30, &[3, 9]),
    (31, &[3, 9]),
    (32, &[3, 9]),
    (33, &[3, 9]),
];

fn seed_one() -> HashSet<SymbolId> {
    HashSet::from([1])
}

#[test]
fn over_budget_fallback_fills_the_budget_from_the_next_wave_rarest_first() {
    let idx = index_of(TWO_WAVES, &[]);
    assert_eq!(idx.select(&seed_one(), 1.0, None, true).len(), 8);
    let (t, sel) = idx.select_within_budget(&seed_one(), 4, None, true);
    assert_eq!(t, 1.0);
    assert_eq!(
        sel,
        HashSet::from([10, 11, 20, 21]),
        "the rare symbol's axioms fill the room left after the first wave",
    );
}

#[test]
fn over_budget_fallback_never_exceeds_a_budget_between_two_depths() {
    let idx = index_of(TWO_WAVES, &[]);
    for budget in 2..8 {
        let (_t, sel) = idx.select_within_budget(&seed_one(), budget, None, true);
        assert_eq!(sel.len(), budget, "budget {budget} is used in full");
        assert!(sel.is_superset(&HashSet::from([10, 11])));
    }
}

#[test]
fn over_budget_fallback_lets_the_seeds_trigger_at_the_default_tolerance() {
    // 12 holds the seed (three occurrences) with the rarer `7` (two), so the
    // strict trigger rejects it.
    let mut pairs = TWO_WAVES.to_vec();
    pairs.extend_from_slice(&[(12, &[1, 7]), (13, &[7, 9])]);
    let idx = index_of(&pairs, &[]);
    assert!(!idx.select(&seed_one(), 1.0, None, true).contains(&12));
    let (_t, sel) = idx.select_within_budget(&seed_one(), 3, None, true);
    assert_eq!(sel, HashSet::from([10, 11, 12]));
}

#[test]
fn over_budget_fallback_keeps_a_superclass_chain_whole_when_it_fits() {
    let mut pairs = TWO_WAVES.to_vec();
    pairs.extend_from_slice(&[(40, &[1, 41]), (41, &[41, 42]), (42, &[42, 43])]);
    let idx = index_of(&pairs, &[(40, 1), (41, 41), (42, 42)]);
    let (_t, sel) = idx.select_within_budget(&seed_one(), 5, None, true);
    assert_eq!(sel, HashSet::from([10, 11, 40, 41, 42]));
}

#[test]
fn over_budget_fallback_bounds_the_chain_when_one_wave_with_it_overruns() {
    let mut pairs = TWO_WAVES.to_vec();
    pairs.extend_from_slice(&[(40, &[1, 41]), (41, &[41, 42]), (42, &[42, 43])]);
    let idx = index_of(&pairs, &[(40, 1), (41, 41), (42, 42)]);
    let (_t, sel) = idx.select_within_budget(&seed_one(), 4, None, true);
    assert_eq!(sel.len(), 4);
    assert!(sel.is_superset(&HashSet::from([10, 11, 40])));
}

#[test]
fn uncounted_axioms_do_not_use_up_the_budget() {
    let idx = index_of(TWO_WAVES, &[]);
    let counts = |sid: SentenceId| sid != 20 && sid != 21;
    let budget = Budget {
        limit: 4,
        counts: &counts,
    };
    let (_t, sel) = idx.select_within_budget_by(&seed_one(), budget, None, true);
    assert_eq!(budget.used(&sel), 4);
    assert!(sel.is_superset(&HashSet::from([10, 11, 20, 21])));
    assert_eq!(sel.len(), 6, "two of the common symbol's axioms fit too");
}

#[test]
fn a_capped_selection_stops_at_the_cap_rather_than_one_past_it() {
    let idx = index_of(TWO_WAVES, &[]);
    let (sel, over) = idx.select_capped(&seed_one(), MAX_AUTO_TOLERANCE, None, false, 3);
    assert!(over);
    assert_eq!(sel.len(), 3);
    let (all, over) = idx.select_capped(&seed_one(), MAX_AUTO_TOLERANCE, None, false, 8);
    assert!(!over, "a selection exactly the size of the cap fits");
    assert_eq!(all.len(), 8);
}

#[test]
fn bookkeeping_heads_are_recognized() {
    let (store, axioms) = store_and_axioms(
        "(documentation Dog EnglishLanguage \"A dog.\")\n\
         (termFormat EnglishLanguage Dog \"dog\")\n\
         (subclass Dog Animal)",
    );
    assert!(store.has_excluded_head(axioms[0]));
    assert!(store.has_excluded_head(axioms[1]));
    assert!(!store.has_excluded_head(axioms[2]));
    assert_eq!(store.filter_excluded_heads(&axioms), vec![axioms[2]]);
}
