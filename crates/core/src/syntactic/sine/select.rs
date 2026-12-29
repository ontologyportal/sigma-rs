//! SInE axiom selection: the BFS over the D-relation and the auto-tolerance
//! budget search.  The maintenance methods live in `index.rs`.

use std::collections::HashSet;

use crate::types::{SentenceId, SymbolId};

use super::params::{default_tolerance, MAX_AUTO_TOLERANCE};
use super::SineIndex;

/// Hard cap on the number of breakpoint steps [`SineIndex::tolerance_breakpoints`]
/// will climb, guarding against pathological conjectures with very many
/// distinct activation thresholds.
const MAX_CLIMB_STEPS: usize = 256;

/// Deepest count [`SineIndex::fit_depth`] will probe when the caller set
/// no depth limit (so a shadow depth limit)
const MAX_FIT_DEPTH: usize = 1024;

/// Tolerance resolution for the auto-selector's binary search.  Bisection
/// stops once the in-budget/over-budget bracket is narrower than this, which
/// (since distinct breakpoints are integer ratios) is fine enough to land on
/// the correct selected set for any realistic KB.
const AUTO_TOLERANCE_RESOLUTION: f32 = 1e-3;

/// Hard cap on auto-selector bisection iterations.  `log2((MAX_AUTO_TOLERANCE
/// - 1) / AUTO_TOLERANCE_RESOLUTION) ≈ 16`, so 32 is generous headroom.
const MAX_BISECT_STEPS: usize = 32;

/// Slack added to the multiplicative trigger comparison so that an axiom
/// whose exact activation tolerance equals the query tolerance is admitted
/// despite f32 rounding.  Safe because all generalities are integers, so a
/// `1e-3` cushion never crosses an integer boundary.
const TRIGGER_EPS: f32 = 1e-3;

/// How [`SineIndex::select_inner`] treats pinned axioms.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PinMode {
    /// Ignore the pin table: the plain SInE trigger relation.
    Off,
    /// Honor pins; `depth_exempt` pins are chased outside the depth limit.
    Exempt,
    /// Honor pins, but the depth limit binds the pinned chain too (one hop
    /// per round).  The budget search uses this to shrink the chain.
    Bounded,
}

impl PinMode {
    fn of(pinned: bool) -> Self {
        if pinned {
            Self::Exempt
        } else {
            Self::Off
        }
    }
}

/// An axiom budget: at most `limit` of the axioms `counts` accepts.  The
/// others (bookkeeping a caller strips before proving) are selected and
/// traversed but cost nothing.
#[derive(Clone, Copy)]
pub(crate) struct Budget<'a> {
    pub limit: usize,
    pub counts: &'a dyn Fn(SentenceId) -> bool,
}

impl<'a> Budget<'a> {
    /// A budget in which every axiom counts.
    pub(crate) fn all(limit: usize) -> Self {
        Self {
            limit,
            counts: &|_| true,
        }
    }

    /// How many of `set`'s axioms count against this budget.
    pub(crate) fn used(&self, set: &HashSet<SentenceId>) -> usize {
        set.iter().filter(|&&sid| (self.counts)(sid)).count()
    }
}

/// The axioms a BFS has selected so far, and how much of its budget (if
/// any) they use.
struct Picked<'a> {
    set: HashSet<SentenceId>,
    used: usize,
    cap: Option<Budget<'a>>,
}

impl<'a> Picked<'a> {
    fn new(cap: Option<Budget<'a>>) -> Self {
        Self {
            set: HashSet::new(),
            used: 0,
            cap,
        }
    }

    /// Whether selecting `sid` would exceed the budget.
    fn full_for(&self, sid: SentenceId) -> bool {
        self.cap
            .is_some_and(|c| self.used >= c.limit && (c.counts)(sid))
    }

    fn contains(&self, sid: &SentenceId) -> bool {
        self.set.contains(sid)
    }

    /// Select `sid`; `true` when it was not selected before.
    fn insert(&mut self, sid: SentenceId) -> bool {
        if !self.set.insert(sid) {
            return false;
        }
        if self.cap.is_none_or(|c| (c.counts)(sid)) {
            self.used += 1;
        }
        true
    }
}

impl SineIndex {
    // -- Selection -----------------------------------------------------------

    /// Run the SInE BFS from `seed_syms` at the given `tolerance`, returning
    /// the sids of every axiom reached.
    ///
    /// Tolerance is a plain parameter; the stored last-used tolerance is
    /// updated by the [`SyntacticLayer::select_axioms`] wrapper, not here.
    ///
    /// `pinned` enables pinned-owner selection (see [`Self::select_inner`]).
    pub fn select(
        &self,
        seed_syms: &HashSet<SymbolId>,
        tolerance: f32,
        depth_limit: Option<usize>,
        pinned: bool,
    ) -> HashSet<SentenceId> {
        let (selected, _next, _over) = self.select_inner(
            seed_syms,
            tolerance,
            tolerance,
            depth_limit,
            PinMode::of(pinned),
            false,
            None,
        );
        selected
    }

    /// Like [`Self::select`], but also returns the *next* tolerance strictly
    /// greater than `tolerance` at which the selected set would grow — i.e.
    /// the smallest activation threshold among edges examined-but-rejected
    /// during this BFS.  Returns `None` when the fixed point has been
    /// reached (no rejected edges) so no larger tolerance changes the result.
    ///
    /// The reported breakpoint is exact for unlimited depth (`depth_limit ==
    /// None`); under a finite depth cap it may under-estimate.
    pub fn select_reporting_next(
        &self,
        seed_syms: &HashSet<SymbolId>,
        tolerance: f32,
        depth_limit: Option<usize>,
        pinned: bool,
    ) -> (HashSet<SentenceId>, Option<f32>) {
        let (selected, next, _over) = self.select_inner(
            seed_syms,
            tolerance,
            tolerance,
            depth_limit,
            PinMode::of(pinned),
            true,
            None,
        );
        (selected, next)
    }

    /// Budget-capped selection: run the BFS but abort as soon as more than
    /// `cap` axioms have been selected, returning `(partial_set, over)` where
    /// `over` is `true` iff the cap was exceeded.  This bounds the cost of an
    /// over-budget probe to `O(cap)` — the binary search in
    /// [`Self::select_within_budget`] never has to compute a full "explosion".
    pub fn select_capped(
        &self,
        seed_syms: &HashSet<SymbolId>,
        tolerance: f32,
        depth_limit: Option<usize>,
        pinned: bool,
        cap: usize,
    ) -> (HashSet<SentenceId>, bool) {
        self.select_capped_by(seed_syms, tolerance, depth_limit, pinned, Budget::all(cap))
    }

    /// [`Self::select_capped`] against a [`Budget`] that may leave some
    /// axioms uncounted.
    fn select_capped_by(
        &self,
        seed_syms: &HashSet<SymbolId>,
        tolerance: f32,
        depth_limit: Option<usize>,
        pinned: bool,
        cap: Budget<'_>,
    ) -> (HashSet<SentenceId>, bool) {
        let (selected, _next, over) = self.select_inner(
            seed_syms,
            tolerance,
            tolerance,
            depth_limit,
            PinMode::of(pinned),
            false,
            Some(cap),
        );
        (selected, over)
    }

    /// Shared BFS core.
    ///
    /// - `pin_mode`: whether to honour the pinned-owner table.  A pinned axiom is triggered
    ///   only by its owner, unconditionally (no tolerance test).  For a pin
    ///   marked `depth_exempt`, the symbols it mentions have their own
    ///   `depth_exempt` pinned axioms chased to closure *outside* the depth
    ///   limit -- so the superclass chain and the argument classes of
    ///   `domain`/`range` declarations are always followed.  Reached symbols
    ///   still join the ordinary frontier, which `depth_limit` governs; a
    ///   pin that is not `depth_exempt` reaches its symbols only that way.
    ///   Under [`PinMode::Bounded`] the depth limit binds the pinned chain
    ///   too (one hop per wave).
    /// - `seed_tolerance`: the tolerance the seed symbols trigger at; every
    ///   other symbol uses `tolerance`.
    /// - `track_next`: record the minimal activation tolerance among rejected
    ///   edges (returned as the second tuple element).
    /// - `cap`: if set, stop before selecting an axiom that would exceed the
    ///   budget; the third tuple element reports whether that happened.
    #[allow(clippy::too_many_arguments)]
    fn select_inner(
        &self,
        seed_syms: &HashSet<SymbolId>,
        tolerance: f32,
        seed_tolerance: f32,
        depth_limit: Option<usize>,
        pin_mode: PinMode,
        track_next: bool,
        cap: Option<Budget<'_>>,
    ) -> (HashSet<SentenceId>, Option<f32>, bool) {
        let pinned = pin_mode != PinMode::Off;
        let exempt = pin_mode == PinMode::Exempt;
        let base_tolerance = tolerance.max(1.0);
        let seed_tolerance = seed_tolerance.max(base_tolerance);
        let mut selected = Picked::new(cap);
        let mut visited_syms: HashSet<SymbolId> = HashSet::new();
        let mut frontier: Vec<SymbolId> = seed_syms.iter().copied().collect();
        let mut depth = 0usize;
        // Smallest activation tolerance among edges we examined but rejected.
        let mut next_breakpoint: Option<f32> = None;
        let mut over = false;
        let mut pin_stack: Vec<SymbolId> = Vec::new();
        let mut pin_done: HashSet<SymbolId> = HashSet::new();
        if pinned {
            for sid in self.higher_order() {
                if selected.insert(sid) {
                    if let Some(entry) = self.axiom(sid) {
                        frontier.extend(entry.syms);
                    }
                }
            }
        }

        'bfs: while !frontier.is_empty() {
            if let Some(limit) = depth_limit {
                if depth >= limit {
                    break;
                }
            }
            let mut wave = std::mem::take(&mut frontier);
            if cap.is_some() {
                self.order_wave(&mut wave, seed_syms);
            }
            let mut next_wave: Vec<SymbolId> = Vec::new();

            for s in wave {
                if !visited_syms.insert(s) {
                    continue;
                }

                let occ_s = self.generality(s);
                if occ_s == 0 {
                    continue;
                }
                let occ_f = occ_s as f32;
                let tolerance = if seed_syms.contains(&s) {
                    seed_tolerance
                } else {
                    base_tolerance
                };

                // Entries are sorted DESC by g_min.  `s` triggers axiom A
                // iff occ(s) <= tolerance * g_min(A); once that fails it
                // fails for every smaller g_min, so we can stop.
                let entries = self.axioms_of_symbol(s);
                for &(gm, axiom_id) in entries.iter() {
                    let rejected = (gm as f32) * tolerance + TRIGGER_EPS < occ_f;
                    if !rejected && selected.contains(&axiom_id) {
                        continue;
                    }
                    // An axiom pinned to another owner is skipped, and never
                    // feeds the next-breakpoint estimate; its entry is only
                    // read when that can change the outcome.
                    let entry = if !rejected || (pinned && track_next) {
                        self.axiom(axiom_id)
                    } else {
                        None
                    };
                    let pin = if pinned {
                        entry.as_ref().and_then(|e| e.pin)
                    } else {
                        None
                    };
                    if pin.is_some_and(|p| p.owner != s) {
                        continue;
                    }
                    if rejected {
                        // occ/gm is the smallest tolerance at which `s`
                        // admits one more axiom (list is descending).
                        if track_next {
                            let cand = occ_f / gm as f32;
                            next_breakpoint = Some(match next_breakpoint {
                                Some(b) if b <= cand => b,
                                _ => cand,
                            });
                        }
                        break;
                    }
                    if selected.full_for(axiom_id) {
                        over = true;
                        break 'bfs;
                    }
                    if selected.insert(axiom_id) {
                        let chase = pinned && pin.is_none_or(|p| p.depth_exempt);
                        if let Some(entry) = entry {
                            for s2 in entry.syms {
                                if chase {
                                    pin_stack.push(s2);
                                }
                                if !visited_syms.contains(&s2) {
                                    next_wave.push(s2);
                                }
                            }
                        }
                    }
                }

                if pinned {
                    pin_done.insert(s);
                    over = self.take_pinned(
                        s,
                        false,
                        &mut selected,
                        &visited_syms,
                        &mut next_wave,
                        &mut pin_stack,
                    );
                    if !exempt {
                        pin_stack.clear();
                    }
                    while !over {
                        let Some(p) = pin_stack.pop() else { break };
                        if pin_done.insert(p) {
                            over = self.take_pinned(
                                p,
                                true,
                                &mut selected,
                                &visited_syms,
                                &mut next_wave,
                                &mut pin_stack,
                            );
                        }
                    }
                    if over {
                        break 'bfs;
                    }
                }
            }
            frontier = next_wave;
            depth += 1;
        }

        crate::emit_event!(crate::progress::ProgressEvent::Log {
            level:   crate::progress::LogLevel::Debug,
            target:  "sigmakee_rs_core::sine",
            message: format!(
                "SineIndex::select: {} seed syms -> {} axioms ({} syms visited, depth {}, tolerance {}{})",
                seed_syms.len(), selected.set.len(), visited_syms.len(), depth, base_tolerance,
                if over { ", capped" } else { "" },
            ),
        });
        (selected.set, next_breakpoint, over)
    }

    /// Order a BFS wave for a capped run, whose result depends on which
    /// symbols are expanded before the cap is hit: the seed symbols first,
    /// then the rest from least to most general, so a budget that cuts a
    /// wave short keeps its most specific axioms.  Duplicates are dropped.
    fn order_wave(&self, wave: &mut Vec<SymbolId>, seed_syms: &HashSet<SymbolId>) {
        wave.sort_unstable();
        wave.dedup();
        wave.sort_by_cached_key(|&s| (!seed_syms.contains(&s), self.generality(s), s));
    }

    /// Select the axioms pinned to `owner` (only the `depth_exempt` ones when
    /// `exempt_only`), queueing every symbol they mention for the next wave
    /// and, for `depth_exempt` pins, for the out-of-depth chase.  Returns
    /// `true` when the budget would be exceeded.
    fn take_pinned(
        &self,
        owner: SymbolId,
        exempt_only: bool,
        selected: &mut Picked<'_>,
        visited_syms: &HashSet<SymbolId>,
        next_wave: &mut Vec<SymbolId>,
        chase: &mut Vec<SymbolId>,
    ) -> bool {
        for &axiom_id in self.pinned_by(owner).iter() {
            if selected.contains(&axiom_id) {
                continue;
            }
            let entry = self.axiom(axiom_id);
            let Some(pin) = self.pinned_of(axiom_id) else {
                continue;
            };
            if exempt_only && !pin.depth_exempt {
                continue;
            }
            if selected.full_for(axiom_id) {
                return true;
            }
            selected.insert(axiom_id);
            for s2 in entry.map(|e| e.syms).unwrap_or_default() {
                if pin.depth_exempt {
                    chase.push(s2);
                }
                if !visited_syms.contains(&s2) {
                    next_wave.push(s2);
                }
            }
        }
        false
    }

    /// The sorted, distinct tolerance breakpoints reachable from `seed_syms`,
    /// i.e. every tolerance value `> 1.0` at which the SInE selection grows,
    /// up to (and excluding past) `max_t`.
    ///
    /// Computed by repeatedly climbing to the next breakpoint reported by
    /// [`Self::select_reporting_next`] — no global enumeration of the index
    /// is required, so the cost is proportional to the number of breakpoints
    /// actually crossed (capped at [`MAX_CLIMB_STEPS`]).
    ///
    /// This is the conjecture-relevant restriction of the paper's
    /// `(A_i, t_i)` activation-threshold list (Hoder & Voronkov §4.1).
    pub fn tolerance_breakpoints(
        &self,
        seed_syms: &HashSet<SymbolId>,
        depth_limit: Option<usize>,
        pinned: bool,
        max_t: f32,
    ) -> Vec<f32> {
        let mut out: Vec<f32> = Vec::new();
        let (_set, mut next) = self.select_reporting_next(seed_syms, 1.0, depth_limit, pinned);
        let mut steps = 0usize;
        while let Some(nt) = next {
            if nt > max_t || steps >= MAX_CLIMB_STEPS {
                break;
            }
            out.push(nt);
            let (_set, n2) = self.select_reporting_next(seed_syms, nt, depth_limit, pinned);
            // Guard against a non-advancing breakpoint (FP corner case).
            if n2.is_some_and(|v| v <= nt) {
                break;
            }
            next = n2;
            steps += 1;
        }
        out
    }

    /// Pinned selection at strict tolerance (the seeds at the default
    /// tolerance) to `depth`, under `pin_mode`, capped at `cap`; the flag
    /// reports an overrun.
    fn select_to_depth(
        &self,
        seed_syms: &HashSet<SymbolId>,
        depth: usize,
        pin_mode: PinMode,
        cap: Option<Budget<'_>>,
    ) -> (HashSet<SentenceId>, bool) {
        let (selected, _next, over) = self.select_inner(
            seed_syms,
            1.0,
            default_tolerance(),
            Some(depth),
            pin_mode,
            false,
            cap,
        );
        (selected, over)
    }

    /// The deepest pinned selection that fits `budget`, topped up to
    /// `budget` from the next wave.
    ///
    /// Symbols trigger at strict tolerance, except that the seed symbols use
    /// the default tolerance so a conjecture symbol still selects the rules
    /// in which a slightly rarer symbol occurs.  Superclass chains stay
    /// whole (outside the depth limit) when one wave with them fits;
    /// otherwise the depth limit binds the pinned chain too.  Selection size
    /// is monotone in depth, so this doubles the depth until a probe overruns
    /// and then bisects; every probe is capped at `budget`.  `depth_limit`,
    /// when set, is the ceiling.  The room left is then filled from the first
    /// wave that does not fit, seed symbols and then the least general
    /// symbols first (see [`Self::order_wave`]).  When even one wave
    /// overruns there is nothing smaller, and that whole one-wave selection
    /// is returned.
    fn fit_depth(
        &self,
        seed_syms: &HashSet<SymbolId>,
        budget: Budget<'_>,
        depth_limit: Option<usize>,
    ) -> HashSet<SentenceId> {
        let mode = if self
            .select_to_depth(seed_syms, 1, PinMode::Exempt, Some(budget))
            .1
        {
            PinMode::Bounded
        } else {
            PinMode::Exempt
        };
        let ceiling = depth_limit.unwrap_or(MAX_FIT_DEPTH).max(1);
        let mut lo = 0usize;
        let mut depth = 1usize;
        let mut hi = loop {
            let (selected, over) = self.select_to_depth(seed_syms, depth, mode, Some(budget));
            if over {
                break depth;
            }
            lo = depth;
            if depth >= ceiling {
                return selected;
            }
            depth = (depth * 2).min(ceiling);
        };
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if self.select_to_depth(seed_syms, mid, mode, Some(budget)).1 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        if lo == 0 {
            return self.select_to_depth(seed_syms, 1, mode, None).0;
        }
        self.select_to_depth(seed_syms, hi, mode, Some(budget)).0
    }

    /// Auto-tolerance selection: return the largest tolerance whose selected
    /// set stays at or below `budget` axioms, together with that selected set.
    ///
    /// Implemented as a **binary search on the tolerance axis**.  Because the
    /// selected set is monotone non-decreasing in tolerance, the in-budget /
    /// over-budget boundary is a single threshold, so bisection on
    /// `[1.0, MAX_AUTO_TOLERANCE]` finds it in `O(log)` probes regardless of
    /// how many activation breakpoints lie below the budget.  Every probe uses
    /// [`Self::select_capped`], so an over-budget probe aborts at `O(budget)`
    /// work and the "explosion" set above the knee is never fully computed.
    ///
    /// Returned guarantees:
    /// - If the strict floor `t = 1.0` already exceeds the budget, the floor
    ///   selection is returned as `(1.0, floor)` (nothing smaller exists) --
    ///   unless `pinned` is on, in which case depth is the next knob: the
    ///   deepest selection that fits, filled up to the budget from the next
    ///   wave (see [`Self::fit_depth`]).
    /// - If the whole reachable set fits the budget, the fixed point is
    ///   returned.
    /// - Otherwise the result is within budget, and the tolerance is the largest
    ///   (to within [`AUTO_TOLERANCE_RESOLUTION`]) that stays in budget.
    pub fn select_within_budget(
        &self,
        seed_syms: &HashSet<SymbolId>,
        budget: usize,
        depth_limit: Option<usize>,
        pinned: bool,
    ) -> (f32, HashSet<SentenceId>) {
        self.select_within_budget_by(seed_syms, Budget::all(budget), depth_limit, pinned)
    }

    /// [`Self::select_within_budget`] against a [`Budget`] that may leave
    /// some axioms uncounted; the guarantees are on the counted axioms.
    pub(crate) fn select_within_budget_by(
        &self,
        seed_syms: &HashSet<SymbolId>,
        budget: Budget<'_>,
        depth_limit: Option<usize>,
        pinned: bool,
    ) -> (f32, HashSet<SentenceId>) {
        // Strict floor.  If even this overruns, nothing smaller is achievable.
        let floor = self.select(seed_syms, 1.0, depth_limit, pinned);
        if budget.used(&floor) > budget.limit {
            // Tolerance cannot shrink pinned axioms, so with pinning on depth
            // is the remaining knob: truncate the chain until it fits.
            if pinned {
                return (1.0, self.fit_depth(seed_syms, budget, depth_limit));
            }
            return (1.0, floor);
        }

        // Does the maximal selection (top of the tolerance range) already fit?
        // If so the whole reachable neighbourhood is within budget — return it.
        let (top_set, top_over) =
            self.select_capped_by(seed_syms, MAX_AUTO_TOLERANCE, depth_limit, pinned, budget);
        if !top_over {
            return (MAX_AUTO_TOLERANCE, top_set);
        }

        // Invariant: `lo` is in budget, `hi` is over budget.  Bisect.
        let mut lo = 1.0f32;
        let mut hi = MAX_AUTO_TOLERANCE;
        let mut steps = 0usize;
        while hi - lo > AUTO_TOLERANCE_RESOLUTION && steps < MAX_BISECT_STEPS {
            let mid = 0.5 * (lo + hi);
            if self
                .select_capped_by(seed_syms, mid, depth_limit, pinned, budget)
                .1
            {
                hi = mid; // over budget
            } else {
                lo = mid; // in budget
            }
            steps += 1;
        }

        // `lo` is the largest tolerance verified in budget; recompute its
        // (uncapped) selection — guaranteed ≤ budget, hence cheap.
        let best = self.select(seed_syms, lo, depth_limit, pinned);
        (lo, best)
    }
}
