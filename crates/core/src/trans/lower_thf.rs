// crates/core/src/trans/lower_thf.rs
//
// SUMO sentence -> THF (`ThfExpr`) lowering — the HIGHER-ORDER sibling of
// `lower.rs`, and a deliberately separate subsystem: the first-order lowering
// is untouched by everything here.
//
// Bi-sorted phase-1 typing (the SUMO-in-THF "plain" scheme):
//   * every individual is `$i`; SUMO's class discipline stays as `instance`
//     guards exactly as in FOF — so, unlike TFF, NO classification walk is
//     needed and variable sorts come purely from signature positions;
//   * an argument position declared at the `Formula` class carries `$o`, and
//     the argument lowers as a FORMULA (this is where `knows`/`believes`/
//     `holdsDuring`/`modalAttribute` content that the FO pipeline drops
//     becomes first-class);
//   * numbers are hidden as `n__…: $i` constants and strings as `str__…: $i`
//     (FOF parity: bi-sorted THF carries no arithmetic), unless THF
//     arithmetic is on (`TranslationLayer::set_thf_arith`): then numbers,
//     variables and argument positions are typed exactly as in TFF (the
//     `term_sorts` policy: per-root classification, declaration-driven call
//     sorts, sort-suffixed variants such as `s__YearFn__1InFn : $int > $i`),
//     numbers emit as `$int`/`$rat`/`$real` numerals, and SUMO arithmetic
//     maps to the interpreted THF symbols (`$sum`, `$less`, `$to_real`, ...);
//   * DUAL CONSTANTS: an APPLIED relation emits at its arrow sort under its
//     usual name (`s__part : $i > $i > $o`), while a relation used as an
//     INDIVIDUAL (e.g. `(instance part TransitiveRelation)`) emits its `$i`
//     mention constant (`s__part__m`) — retyping instead would make every
//     taxonomy fact about relations ill-typed;
//   * `KappaFn` builds a genuine lambda: `(KappaFn ?V φ)` lowers to
//     `(s__KappaFn @ ^[V:$i]: φ)`, and problem assembly appends the
//     comprehension axiom connecting it to `instance`.
//
// Sentences that cannot lower carry a structured [`ThfDrop`] reason instead
// of a silent `None` — the auditable-exclusion principle.

use std::collections::{HashMap, HashSet};

use crate::semantics::consts::ASSIGNMENT_FN;
use crate::semantics::types::Scope;
use crate::trans::builtins::{numeric_constant_value, SumoArith};
use crate::trans::caches::ho_signatures::{HoSignature, KAPPA_FN};
#[cfg(feature = "external-prover")]
use crate::trans::ir::HoProblem;
use crate::trans::ir::{HoSort, ThfConst, ThfExpr};
use crate::trans::lower::tff_sort_suffix;
#[cfg(feature = "external-prover")]
use crate::trans::lower::ConjunctionVars;
use crate::trans::sort::numeric_literal_sort;
use crate::trans::term_sorts::{unified_numeric, unify_numeric_call, widens_to, VarSorts};
use crate::trans::{Sort, TranslationLayer};
use crate::types::{Element, Literal, OpKind, Sentence};
use crate::{SentenceId, SymbolId};

/// A lowered root sentence: the (free-var-wrapped) expression plus the
/// constant declarations it needs.  The THF analog of `CachedFormula`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ThfCached {
    pub expr: ThfExpr,
    pub decls: Vec<ThfConst>,
    /// Definition axioms introduced by lambda lifting (`kdef_<sid>`): each
    /// `KappaFn` lambda becomes a fresh defined predicate closed over its
    /// captured variables — Vampire 5.0.1 proves the lifted (lambda-free)
    /// form directly, while explicit `^`-terms defeat its calculus.
    pub defs: Vec<ThfExpr>,
}

/// Why a sentence did not lower to THF.  Structured so exclusions are
/// auditable (surfaced as debug logs / future diagnostics), never silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ThfDrop {
    /// Suppressed by the rewrite pass (a synthetic stands in for it).
    Suppressed,
    /// The sentence body is gone from the store.
    MissingSentence,
    /// A row variable survived to lowering (row expansion happens upstream;
    /// a leftover one cannot be typed).
    RowVariable,
    /// A quantifier/operator/function where a formula head must be, or a
    /// bare non-formula construct in formula position.
    UnsupportedHead,
    /// A predicate application (a `$o` expression) in a `$i` term position.
    FormulaInTermPosition,
    /// A variable used both as an individual and as a formula in one root.
    MixedVarSort,
    /// The modal (possible-worlds) variant cannot world-index the sentence:
    /// a `KappaFn` lambda, a predicate variable, or a variable-headed
    /// application (`trans/lower_modal.rs`).
    ModalUnsupported,
    /// THF arithmetic: an equality between a numeric and a `$i` term (not
    /// typable, as in TFF).
    NumericSortClash,
}

/// Cache value for `translation::formulas_thf`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ThfEntry {
    Formula(ThfCached),
    Dropped(ThfDrop),
}

/// Per-sentence declaration accumulator (deduped within one sentence;
/// cross-sentence dedup happens in [`HoProblem::declare`]).
#[derive(Default)]
struct ThfDecls {
    list: Vec<ThfConst>,
    seen: HashSet<String>,
    defs: Vec<ThfExpr>,
}

impl ThfDecls {
    fn ensure(&mut self, name: &str, sort: HoSort) {
        if self.seen.insert(name.to_string()) {
            self.list.push(ThfConst {
                name: name.to_string(),
                sort,
            });
        }
    }
}

/// Per-root lowering context.
struct ThfCtx<'a> {
    scope: Scope,
    /// Variable SymbolId -> THF sort (`$o` iff the variable occurs in a
    /// formula position somewhere in this root).
    vars: &'a HashMap<SymbolId, HoSort>,
    /// THF arithmetic: the TFF classification of the root's variables
    /// (empty when arithmetic is off).
    nums: &'a VarSorts,
    /// THF arithmetic is on.
    arith: bool,
}

/// The binder sort of variable `id`: `$o` for a formula variable, else its
/// numeric sort under THF arithmetic, else `$i`.
fn binder_sort(vars: &HashMap<SymbolId, HoSort>, nums: &VarSorts, id: SymbolId) -> HoSort {
    match vars.get(&id) {
        Some(HoSort::O) => HoSort::O,
        Some(s @ HoSort::Fn(..)) => s.clone(),
        _ => nums.get(&id).map_or(HoSort::I, |s| HoSort::from(*s)),
    }
}

/// The first-order sort of a THF sort, if it has one.
fn ho_to_sort(s: &HoSort) -> Option<Sort> {
    match s {
        HoSort::I => Some(Sort::Individual),
        HoSort::Int => Some(Sort::Integer),
        HoSort::Rat => Some(Sort::Rational),
        HoSort::Real => Some(Sort::Real),
        _ => None,
    }
}

/// Is `sentence` `(AssignmentFn ?F args...)` with a (non-row) variable `?F`?
fn assignment_var(sentence: &Sentence) -> Option<SymbolId> {
    match &sentence.elements[..] {
        [Element::Symbol(head), Element::Variable {
            id, is_row: false, ..
        }, ..]
            if head.id() == ASSIGNMENT_FN.id() =>
        {
            Some(*id)
        }
        _ => None,
    }
}

/// A numeric literal as a THF numeral of its shape, or written directly at
/// a wider `expected` sort (`5` at `$real` is `5.0`), as TFF does.
fn thf_numeral(n: &str, expected: Option<Sort>) -> String {
    match (numeric_literal_sort(n), expected) {
        (Sort::Integer, Some(Sort::Real)) => format!("{n}.0"),
        (Sort::Integer, Some(Sort::Rational)) => format!("{n}/1"),
        _ => n.to_string(),
    }
}

/// `t` coerced from `from` up to `to` (`$to_real` / `$to_rat`), unchanged
/// when no widening applies.
fn thf_widen(t: ThfExpr, from: Sort, to: Sort) -> ThfExpr {
    if from == to || !widens_to(from, to) {
        return t;
    }
    let f = if to == Sort::Real {
        "$to_real"
    } else {
        "$to_rat"
    };
    ThfExpr::App(Box::new(ThfExpr::Const(f.into())), Box::new(t))
}

impl TranslationLayer {
    // -- public entry points -------------------------------------------------

    /// Lower a root sentence for the `formulas_thf` cache: free variables
    /// universally quantified at their inferred THF sorts.
    pub(crate) fn lower_root_thf(&self, sid: SentenceId) -> ThfEntry {
        if self.suppressed.read().unwrap().contains(&sid) {
            return ThfEntry::Dropped(ThfDrop::Suppressed);
        }
        let scope = self.scope_of(sid);
        match self.lower_thf_inner(sid, scope, /*existential*/ false) {
            Ok((cached, _)) => ThfEntry::Formula(cached),
            Err(drop) => ThfEntry::Dropped(drop),
        }
    }

    /// Lower a multi-root conjecture as ONE conjunction with the free-variable
    /// union wrapped existentially once (same soundness argument as the FO
    /// `lower_conjecture_set`: CAF-split `(and …)` queries share variable
    /// SymbolIds but not indices).
    #[cfg(feature = "external-prover")]
    pub(crate) fn lower_conjecture_thf(
        &self,
        sids: &[SentenceId],
        scope: Option<Scope>,
    ) -> Option<ThfCached> {
        if sids.is_empty() {
            return None;
        }
        let mut bodies: Vec<ThfExpr> = Vec::with_capacity(sids.len());
        let mut decls = ThfDecls::default();
        let mut vars = ConjunctionVars::default();
        let mut var_sorts_all: HashMap<SymbolId, HoSort> = HashMap::new();
        let mut nums_all: VarSorts = VarSorts::new();
        let arith = self.thf_arith();

        for &sid in sids {
            if self.suppressed.read().unwrap().contains(&sid) {
                return None;
            }
            let s = scope.unwrap_or_else(|| self.scope_of(sid));
            let sentence = self.semantic.syntactic.sentence(sid)?;
            let (remap, vids) = vars.register(&self.semantic.syntactic, sid);

            let mut var_sorts = self.thf_var_sorts(sid, s);
            let nums = if arith {
                self.classified_var_sorts(sid, s, &vids)
            } else {
                VarSorts::new()
            };
            if let Err(reason) = self.thf_head_var_sorts(sid, s, &nums, arith, &mut var_sorts) {
                crate::log!(
                    Debug,
                    "sigmakee_rs_core::trans",
                    format!("thf: conjecture sid {sid} dropped: {reason:?}")
                );
                return None;
            }
            let ctx = ThfCtx {
                scope: s,
                vars: &var_sorts,
                nums: &nums,
                arith,
            };
            let mut body = match self.thf_formula(&sentence, &ctx, &mut decls) {
                Ok(b) => b,
                Err(reason) => {
                    crate::log!(
                        Debug,
                        "sigmakee_rs_core::trans",
                        format!("thf: conjecture sid {sid} dropped: {reason:?}")
                    );
                    return None;
                }
            };
            remap_thf_vars(&mut body, &remap);
            bodies.push(body);
            for (k, v) in var_sorts {
                // `$o` evidence from any conjunct wins for the shared binder.
                var_sorts_all
                    .entry(k)
                    .and_modify(|e| {
                        if v == HoSort::O || matches!(v, HoSort::Fn(..)) {
                            *e = v.clone();
                        }
                    })
                    .or_insert(v);
            }
            for (k, v) in nums {
                nums_all
                    .entry(k)
                    .and_modify(|e| *e = (*e).max(v))
                    .or_insert(v);
            }
        }

        let free = vars.free();

        let mut expr = if bodies.len() == 1 {
            bodies.pop().unwrap()
        } else {
            ThfExpr::And(bodies)
        };
        for &(id, idx) in free.iter().rev() {
            let sort = binder_sort(&var_sorts_all, &nums_all, id);
            expr = ThfExpr::Exists(idx, sort, Box::new(expr));
        }
        Some(ThfCached {
            expr,
            decls: decls.list,
            defs: decls.defs,
        })
    }

    // -- the shared core -------------------------------------------------------

    fn lower_thf_inner(
        &self,
        sid: SentenceId,
        scope: Scope,
        existential: bool,
    ) -> Result<(ThfCached, HashMap<SymbolId, HoSort>), ThfDrop> {
        let sentence = self
            .semantic
            .syntactic
            .sentence(sid)
            .ok_or(ThfDrop::MissingSentence)?;

        let mut var_sorts = self.thf_var_sorts(sid, scope);
        let (all, free) = self.root_vars(sid);
        let arith = self.thf_arith();
        let nums = if arith {
            self.classified_var_sorts(sid, scope, &all)
        } else {
            VarSorts::new()
        };
        self.thf_head_var_sorts(sid, scope, &nums, arith, &mut var_sorts)?;
        let mut decls = ThfDecls::default();
        let ctx = ThfCtx {
            scope,
            vars: &var_sorts,
            nums: &nums,
            arith,
        };
        let body = self.thf_formula(&sentence, &ctx, &mut decls)?;

        // Free variables wrap at their inferred sorts.
        let mut expr = body;
        for &(id, idx) in free.iter().rev() {
            let sort = binder_sort(&var_sorts, &nums, id);
            expr = if existential {
                ThfExpr::Exists(idx, sort, Box::new(expr))
            } else {
                ThfExpr::Forall(idx, sort, Box::new(expr))
            };
        }
        Ok((
            ThfCached {
                expr,
                decls: decls.list,
                defs: decls.defs,
            },
            var_sorts,
        ))
    }

    /// One walk over the root: a variable is `$o` iff it occurs in a formula
    /// position — a `$o`-declared argument slot, or directly under a logical
    /// connective / as a quantifier body.  Everything else is `$i`.
    fn thf_var_sorts(&self, sid: SentenceId, scope: Scope) -> HashMap<SymbolId, HoSort> {
        let mut out: HashMap<SymbolId, HoSort> = HashMap::new();
        let mut stack = vec![sid];
        let mut seen: HashSet<SentenceId> = HashSet::new();
        let syn = &self.semantic.syntactic;
        while let Some(s) = stack.pop() {
            if !seen.insert(s) {
                continue;
            }
            let Some(sentence) = syn.sentence(s) else {
                continue;
            };
            for el in sentence.elements.iter() {
                if let Element::Sub(sub) = el {
                    stack.push(*sub);
                }
            }
            match sentence.elements.first() {
                Some(Element::Op(op)) => {
                    // Variables sitting directly in connective/body positions
                    // are formulas.  (Quantifier var-lists are element 1 of
                    // ForAll/Exists and contain Variables at `$i`-binder
                    // positions — skip them.)
                    // `equal`'s arguments are terms, not formulas: a variable
                    // there is `$o` only when equated with a `$o` term.
                    if matches!(op, OpKind::Equal) {
                        if let [_, a, b] = &sentence.elements[..] {
                            for (v, other) in [(a, b), (b, a)] {
                                if let Element::Variable { id, .. } = v {
                                    if self.is_formula_valued(other, scope) {
                                        out.insert(*id, HoSort::O);
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    let body_args: &[Element] = match op {
                        OpKind::ForAll | OpKind::Exists => &sentence.elements[2..],
                        _ => &sentence.elements[1..],
                    };
                    for el in body_args {
                        if let Element::Variable { id, .. } = el {
                            out.insert(*id, HoSort::O);
                        }
                    }
                }
                Some(Element::Symbol(head)) => {
                    if head.name().as_ref() == KAPPA_FN {
                        // (KappaFn ?V body): ?V is the `$i` binder; the body
                        // slot is a formula position handled by recursion.
                        if let Some(Element::Variable { id, .. }) = sentence.elements.get(2) {
                            out.insert(*id, HoSort::O);
                        }
                        continue;
                    }
                    let sig = self.ho_signature_scoped(head.id(), scope);
                    if let Some(sig) = sig {
                        for (i, el) in sentence.elements[1..].iter().enumerate() {
                            if let Element::Variable { id, .. } = el {
                                if sig.args.get(i) == Some(&HoSort::O) {
                                    out.insert(*id, HoSort::O);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Arrow sorts of the root's higher-order variables, added to `vars`: a
    /// variable heading a sentence, `(?P a b)`, is a predicate over its
    /// arguments' sorts; the function variable of `(AssignmentFn ?F a)` maps
    /// them to the numeric sort its context gives the application (an
    /// equation or an arithmetic relation; under THF arithmetic), else `$i`.
    /// Argument sorts are inferred as in TFF.  Two uses at different sorts
    /// are [`ThfDrop::MixedVarSort`].
    fn thf_head_var_sorts(
        &self,
        sid: SentenceId,
        scope: Scope,
        nums: &VarSorts,
        arith: bool,
        vars: &mut HashMap<SymbolId, HoSort>,
    ) -> Result<(), ThfDrop> {
        let syn = &self.semantic.syntactic;
        let mut sentences = Vec::new();
        let mut stack = vec![sid];
        let mut seen: HashSet<SentenceId> = HashSet::new();
        while let Some(s) = stack.pop() {
            if !seen.insert(s) {
                continue;
            }
            let Some(sentence) = syn.sentence(s) else {
                continue;
            };
            for el in sentence.elements.iter() {
                if let Element::Sub(sub) = el {
                    stack.push(*sub);
                }
            }
            sentences.push((s, sentence));
        }
        // A quantifier's variable list `(?F ?X)` is not an application.
        let var_lists: HashSet<SentenceId> = sentences
            .iter()
            .filter_map(|(_, sentence)| match &sentence.elements[..] {
                [Element::Op(OpKind::ForAll | OpKind::Exists), Element::Sub(vl), ..] => Some(*vl),
                _ => None,
            })
            .collect();
        sentences.retain(|(s, _)| !var_lists.contains(s));

        let arg_sort = |el: &Element| -> HoSort {
            if let Element::Variable { id, .. } = el {
                if vars.get(id) == Some(&HoSort::O) {
                    return HoSort::O;
                }
            }
            if arith {
                self.infer_term_sort(el, scope, nums)
                    .map_or(HoSort::I, HoSort::from)
            } else {
                HoSort::I
            }
        };
        // Function-variable applications, by sid, with their variable.
        let mut fn_apps: HashMap<SentenceId, SymbolId> = HashMap::new();
        let mut found: Vec<(SymbolId, Vec<HoSort>, Option<HoSort>)> = Vec::new();
        for (s, sentence) in &sentences {
            match sentence.elements.first() {
                Some(Element::Variable {
                    id, is_row: false, ..
                }) => {
                    let args = sentence.elements[1..].iter().map(arg_sort).collect();
                    found.push((*id, args, Some(HoSort::O)));
                }
                _ => {
                    if let Some(id) = assignment_var(sentence) {
                        let args = sentence.elements[2..].iter().map(arg_sort).collect();
                        fn_apps.insert(*s, id);
                        found.push((id, args, None));
                    }
                }
            }
        }
        if found.is_empty() {
            return Ok(());
        }

        // A function variable's result: the sort of what its application is
        // equated or compared with.
        let mut results: HashMap<SymbolId, HoSort> = HashMap::new();
        if arith {
            let app_var = |el: &Element| match el {
                Element::Sub(sub) => fn_apps.get(sub).copied(),
                _ => None,
            };
            for (_, sentence) in &sentences {
                let args = &sentence.elements[1..];
                let relates = match sentence.elements.first() {
                    Some(Element::Op(OpKind::Equal)) => true,
                    Some(Element::Symbol(head)) => {
                        SumoArith::from_sumo_name(&head.name()).is_some()
                    }
                    _ => false,
                };
                if !relates {
                    continue;
                }
                for (i, el) in args.iter().enumerate() {
                    let Some(var) = app_var(el) else { continue };
                    let other = args
                        .iter()
                        .enumerate()
                        .filter(|&(j, o)| j != i && app_var(o).is_none())
                        .find_map(|(_, o)| {
                            self.infer_term_sort(o, scope, nums)
                                .filter(|&s| s != Sort::Individual)
                        });
                    if let Some(sort) = other {
                        results.entry(var).or_insert(HoSort::from(sort));
                    }
                }
            }
        }

        for (id, args, ret) in found {
            let ret = ret.unwrap_or_else(|| results.get(&id).cloned().unwrap_or(HoSort::I));
            let sort = HoSort::curry(&args, ret);
            match vars.get(&id) {
                None => {
                    vars.insert(id, sort);
                }
                Some(prev) if *prev == sort => {}
                Some(_) => return Err(ThfDrop::MixedVarSort),
            }
        }
        Ok(())
    }

    /// [`rel_name`](Self::rel_name), plus an arity suffix when `call_arity`
    /// differs from the declared signature's (a row-variable instance of a
    /// schema at another arity): one constant cannot have two arrow sorts.
    fn thf_rel_name(
        &self,
        head: &crate::types::InternedSym,
        call_arity: usize,
        sig: &HoSignature,
    ) -> String {
        let name = self.rel_name(head, call_arity);
        let variadic = self.semantic.arity(head.id()) == Some(-1);
        if !variadic && !sig.args.is_empty() && sig.args.len() != call_arity {
            format!("{name}__{call_arity}")
        } else {
            name
        }
    }

    /// Is `el` an application of a function whose THF result is `$o` (a
    /// `Formula`-valued function such as `PremisesFn`)?
    fn is_formula_valued(&self, el: &Element, scope: Scope) -> bool {
        let Element::Sub(sid) = el else {
            return false;
        };
        let Some(sentence) = self.semantic.syntactic.sentence(*sid) else {
            return false;
        };
        match sentence.elements.first() {
            Some(Element::Symbol(head)) => self
                .ho_signature_scoped(head.id(), scope)
                .is_some_and(|sig| sig.ret == Some(HoSort::O)),
            _ => false,
        }
    }

    // -- formula-position lowering ---------------------------------------------

    fn thf_formula(
        &self,
        sentence: &Sentence,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        match sentence.elements.first().ok_or(ThfDrop::UnsupportedHead)? {
            Element::Op(op) => self.thf_operator(op.clone(), sentence, ctx, decls),
            Element::Symbol(_) => self.thf_atom(sentence, ctx, decls),
            Element::Variable { .. } => self.thf_var_app(&sentence.elements, ctx, decls),
            _ => Err(ThfDrop::UnsupportedHead),
        }
    }

    fn thf_operator(
        &self,
        op: OpKind,
        sentence: &Sentence,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        let args = &sentence.elements[1..];
        match op {
            OpKind::And | OpKind::Or => {
                let mut es = Vec::with_capacity(args.len());
                for e in args {
                    es.push(self.thf_child_formula(e, ctx, decls)?);
                }
                if es.is_empty() {
                    return Err(ThfDrop::UnsupportedHead);
                }
                Ok(if matches!(op, OpKind::And) {
                    ThfExpr::And(es)
                } else {
                    ThfExpr::Or(es)
                })
            }
            OpKind::Not => Ok(ThfExpr::Not(Box::new(self.thf_child_formula(
                args.first().ok_or(ThfDrop::UnsupportedHead)?,
                ctx,
                decls,
            )?))),
            OpKind::Implies => {
                let a = self.thf_child_formula(
                    args.first().ok_or(ThfDrop::UnsupportedHead)?,
                    ctx,
                    decls,
                )?;
                let b = self.thf_child_formula(
                    args.get(1).ok_or(ThfDrop::UnsupportedHead)?,
                    ctx,
                    decls,
                )?;
                Ok(ThfExpr::Imp(Box::new(a), Box::new(b)))
            }
            OpKind::Iff => {
                let a = self.thf_child_formula(
                    args.first().ok_or(ThfDrop::UnsupportedHead)?,
                    ctx,
                    decls,
                )?;
                let b = self.thf_child_formula(
                    args.get(1).ok_or(ThfDrop::UnsupportedHead)?,
                    ctx,
                    decls,
                )?;
                Ok(ThfExpr::Iff(Box::new(a), Box::new(b)))
            }
            OpKind::Equal => {
                let a_el = args.first().ok_or(ThfDrop::UnsupportedHead)?;
                let b_el = args.get(1).ok_or(ThfDrop::UnsupportedHead)?;
                let arrow = |el: &Element| match el {
                    Element::Variable { id, .. } => match ctx.vars.get(id) {
                        Some(s @ HoSort::Fn(..)) => Some(s.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(sort) = arrow(a_el).or_else(|| arrow(b_el)) {
                    let a = self.thf_value_at(a_el, &sort, ctx, decls)?;
                    let b = self.thf_value_at(b_el, &sort, ctx, decls)?;
                    return Ok(ThfExpr::Eq(Box::new(a), Box::new(b)));
                }
                let is_o = |el: &Element| match el {
                    Element::Variable { id, .. } => ctx.vars.get(id) == Some(&HoSort::O),
                    _ => self.is_formula_valued(el, ctx.scope),
                };
                if is_o(a_el) != is_o(b_el) {
                    return Err(ThfDrop::FormulaInTermPosition);
                }
                if is_o(a_el) {
                    let mut side = |el: &Element| match el {
                        Element::Variable { .. } => self.thf_child_formula(el, ctx, decls),
                        _ => self.thf_term(el, ctx, decls),
                    };
                    let a = side(a_el)?;
                    let b = side(b_el)?;
                    return Ok(ThfExpr::Eq(Box::new(a), Box::new(b)));
                }
                if !ctx.arith {
                    let a = self.thf_term(a_el, ctx, decls)?;
                    let b = self.thf_term(b_el, ctx, decls)?;
                    return Ok(ThfExpr::Eq(Box::new(a), Box::new(b)));
                }
                // Each side at the other's sort, so the narrower one widens.
                // A term the inference cannot sort (an application of a
                // symbol not declared a function in this scope) lowers at `$i`.
                let sort = |el| Some(self.thf_infer_sort(el, ctx).unwrap_or(Sort::Individual));
                let (sa, sb) = (sort(a_el), sort(b_el));
                if (sa == Some(Sort::Individual)) != (sb == Some(Sort::Individual)) {
                    return Err(ThfDrop::NumericSortClash);
                }
                let a = self.thf_term_at(a_el, sb, sa, ctx, decls)?;
                let b = self.thf_term_at(b_el, sa, sb, ctx, decls)?;
                Ok(ThfExpr::Eq(Box::new(a), Box::new(b)))
            }
            OpKind::ForAll | OpKind::Exists => {
                let exist = matches!(op, OpKind::Exists);
                let ids: Vec<(SymbolId, u32)> =
                    match args.first().ok_or(ThfDrop::UnsupportedHead)? {
                        Element::Sub(vl_sid) => {
                            let vl = self
                                .semantic
                                .syntactic
                                .sentence(*vl_sid)
                                .ok_or(ThfDrop::MissingSentence)?;
                            vl.elements
                                .iter()
                                .filter_map(|e| match e {
                                    Element::Variable {
                                        id,
                                        var_index,
                                        is_row: false,
                                        ..
                                    } => Some((*id, *var_index)),
                                    _ => None,
                                })
                                .collect()
                        }
                        _ => Vec::new(),
                    };
                let body = self.thf_child_formula(
                    args.get(1).ok_or(ThfDrop::UnsupportedHead)?,
                    ctx,
                    decls,
                )?;
                let mut f = body;
                for (id, idx) in ids.into_iter().rev() {
                    let sort = binder_sort(ctx.vars, ctx.nums, id);
                    f = if exist {
                        ThfExpr::Exists(idx, sort, Box::new(f))
                    } else {
                        ThfExpr::Forall(idx, sort, Box::new(f))
                    };
                }
                Ok(f)
            }
        }
    }

    /// A child element in FORMULA position.
    fn thf_child_formula(
        &self,
        el: &Element,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        match el {
            Element::Sub(sid) => {
                let s = self
                    .semantic
                    .syntactic
                    .sentence(*sid)
                    .ok_or(ThfDrop::MissingSentence)?;
                self.thf_formula(&s, ctx, decls)
            }
            Element::Variable { id, is_row, .. } => {
                if *is_row {
                    return Err(ThfDrop::RowVariable);
                }
                // The var-sort pass marked formula-position variables `$o`;
                // a variable reaching here at `$i` is used both ways.
                if ctx.vars.get(id) != Some(&HoSort::O) {
                    return Err(ThfDrop::MixedVarSort);
                }
                let idx = self.thf_var_index(el)?;
                Ok(ThfExpr::Var(idx))
            }
            Element::Symbol(sym) => {
                // `True` / `False` constants, else a propositional atom at `$o`
                // (a formula-valued individual, e.g. `Form` in
                // `(modalAttribute Form Obligation)`): a DISTINCT `__o`
                // constant, so it never collides with a `$i` use of the same
                // symbol elsewhere.
                match &*sym.name() {
                    "True" => Ok(ThfExpr::True),
                    "False" => Ok(ThfExpr::False),
                    _ => {
                        let name = format!("{}__o", sym.tptp_sym_name());
                        decls.ensure(&name, HoSort::O);
                        Ok(ThfExpr::Const(name))
                    }
                }
            }
            _ => Err(ThfDrop::UnsupportedHead),
        }
    }

    /// A Symbol-headed sentence in formula position: a (curried) predicate
    /// application at its arrow sort.
    fn thf_atom(
        &self,
        sentence: &Sentence,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        let head = match sentence.elements.first() {
            Some(Element::Symbol(sym)) => sym,
            _ => return Err(ThfDrop::UnsupportedHead),
        };
        if head.name().as_ref() == KAPPA_FN {
            // KappaFn is a term former; it cannot head a formula.
            return Err(ThfDrop::UnsupportedHead);
        }
        // A function application cannot be a formula.
        if self.semantic.is_function_scoped(head.id(), ctx.scope) {
            return Err(ThfDrop::UnsupportedHead);
        }
        let args = &sentence.elements[1..];
        let sig = self
            .ho_signature_scoped(head.id(), ctx.scope)
            .unwrap_or(HoSignature {
                args: Vec::new(),
                ret: None,
            });

        if ctx.arith {
            return self.thf_numeric_call(head, args, &sig, None, ctx, decls);
        }

        let name = self.thf_rel_name(head, args.len(), &sig);
        decls.ensure(&name, sig.arrow_sort(args.len()));

        let mut lowered = Vec::with_capacity(args.len());
        for (i, el) in args.iter().enumerate() {
            let e = if sig.args.get(i) == Some(&HoSort::O) {
                self.thf_child_formula(el, ctx, decls)?
            } else {
                self.thf_term(el, ctx, decls)?
            };
            lowered.push(e);
        }
        Ok(ThfExpr::apply(ThfExpr::Const(name), lowered))
    }

    /// THF arithmetic: a relation or function application typed like its TFF
    /// counterpart.  `ret` is `None` for a predicate, else the function's
    /// THF result sort before numeric typing (`$o` for a Formula range).
    /// An all-numeric SUMO comparison or arithmetic function becomes the
    /// interpreted THF symbol; everything else is a sort-suffixed variant
    /// whose `$o` positions stay formulas.
    fn thf_numeric_call(
        &self,
        head: &crate::types::InternedSym,
        args: &[Element],
        sig: &HoSignature,
        ret: Option<HoSort>,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        let is_formula = |i: usize| sig.args.get(i) == Some(&HoSort::O);
        let actual: Vec<Option<Sort>> = args
            .iter()
            .enumerate()
            .map(|(i, e)| {
                if is_formula(i) {
                    None
                } else {
                    self.thf_infer_sort(e, ctx)
                }
            })
            .collect();
        let mut call = self.resolve_call_sorts(head.id(), &actual, ctx.scope);
        for (i, c) in call.iter_mut().enumerate() {
            if is_formula(i) {
                *c = Sort::Individual;
            }
        }
        let arith = SumoArith::from_sumo_name(&head.name());
        if let Some(a) = &arith {
            if a.is_predicate() == ret.is_none() {
                unify_numeric_call(&mut call);
            }
        }

        let mut lowered = Vec::with_capacity(args.len());
        for (i, el) in args.iter().enumerate() {
            lowered.push(if is_formula(i) {
                self.thf_child_formula(el, ctx, decls)?
            } else {
                self.thf_term_at(el, call.get(i).copied(), actual[i], ctx, decls)?
            });
        }

        if let (Some(a), Some(sort)) = (arith, unified_numeric(&call)) {
            let interpreted = if ret.is_none() {
                a.to_ir_pred(sort).map(|p| p.name().to_string())
            } else {
                a.to_ir_fn(sort).map(|f| f.name().to_string())
            };
            if let Some(name) = interpreted {
                return Ok(ThfExpr::apply(ThfExpr::Const(name), lowered));
            }
        }

        let (ret_sort, ret_ho) = match ret {
            None => (None, HoSort::O),
            Some(HoSort::O) => (Some(Sort::Individual), HoSort::O),
            Some(_) => {
                let r = self.ret_sort(head.id(), ctx.scope);
                (Some(r), HoSort::from(r))
            }
        };
        let name = format!(
            "{}{}",
            self.thf_rel_name(head, args.len(), sig),
            tff_sort_suffix(&call, ret_sort)
        );
        let arg_sorts: Vec<HoSort> = (0..args.len())
            .map(|i| {
                if is_formula(i) {
                    HoSort::O
                } else {
                    HoSort::from(call[i])
                }
            })
            .collect();
        decls.ensure(&name, HoSort::curry(&arg_sorts, ret_ho));
        Ok(ThfExpr::apply(ThfExpr::Const(name), lowered))
    }

    // -- term-position lowering --------------------------------------------------

    fn thf_term(
        &self,
        el: &Element,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        let actual = if ctx.arith {
            self.thf_infer_sort(el, ctx)
        } else {
            None
        };
        self.thf_term_at(el, actual, actual, ctx, decls)
    }

    /// [`infer_term_sort`](Self::infer_term_sort), knowing the result sort of
    /// a function-variable application `(AssignmentFn ?F ...)`.
    fn thf_infer_sort(&self, el: &Element, ctx: &ThfCtx<'_>) -> Option<Sort> {
        if let Element::Sub(sid) = el {
            if let Some(sentence) = self.semantic.syntactic.sentence(*sid) {
                if let Some(id) = assignment_var(&sentence) {
                    if let Some(HoSort::Fn(..)) = ctx.vars.get(&id) {
                        let (_, ret) = ctx.vars[&id].uncurry();
                        return ho_to_sort(&ret);
                    }
                }
            }
        }
        self.infer_term_sort(el, ctx.scope, ctx.nums)
    }

    /// The application of a higher-order variable to `elements[1..]`
    /// (`elements[0]` is the variable): `(?P a b)` as `P @ a @ b`, each
    /// argument at the sort the variable's arrow gives it.
    fn thf_var_app(
        &self,
        elements: &[Element],
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        let var = elements.first().ok_or(ThfDrop::UnsupportedHead)?;
        let Element::Variable { id, is_row, .. } = var else {
            return Err(ThfDrop::UnsupportedHead);
        };
        if *is_row {
            return Err(ThfDrop::RowVariable);
        }
        let Some(sort @ HoSort::Fn(..)) = ctx.vars.get(id) else {
            return Err(ThfDrop::MixedVarSort);
        };
        let (arg_sorts, _) = sort.uncurry();
        let args = &elements[1..];
        if arg_sorts.len() != args.len() {
            return Err(ThfDrop::MixedVarSort);
        }
        let mut lowered = Vec::with_capacity(args.len());
        for (el, s) in args.iter().zip(&arg_sorts) {
            lowered.push(if *s == HoSort::O {
                self.thf_child_formula(el, ctx, decls)?
            } else if ctx.arith {
                let expected = ho_to_sort(s);
                let actual = self.thf_infer_sort(el, ctx);
                self.thf_term_at(el, expected, actual, ctx, decls)?
            } else {
                self.thf_term(el, ctx, decls)?
            });
        }
        Ok(ThfExpr::apply(
            ThfExpr::Var(self.thf_var_index(var)?),
            lowered,
        ))
    }

    /// One side of an equation with a higher-order variable of `sort`: the
    /// variable itself, or a relation named as a value (`(equal ?P lessThan)`):
    /// an all-numeric SUMO comparison as its interpreted symbol (`$less`),
    /// any other relation at its arrow sort, which must be `sort`.
    fn thf_value_at(
        &self,
        el: &Element,
        sort: &HoSort,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        match el {
            Element::Variable { id, .. } if ctx.vars.get(id) == Some(sort) => {
                Ok(ThfExpr::Var(self.thf_var_index(el)?))
            }
            Element::Symbol(sym) if self.semantic.is_relation_scoped(sym.id(), ctx.scope) => {
                let (args, ret) = sort.uncurry();
                if ctx.arith && ret == HoSort::O {
                    if let Some(a) = SumoArith::from_sumo_name(&sym.name()) {
                        let numeric: Vec<Sort> = args.iter().filter_map(ho_to_sort).collect();
                        let unified = (numeric.len() == args.len())
                            .then(|| unified_numeric(&numeric))
                            .flatten();
                        if let Some(p) = unified.and_then(|s| a.to_ir_pred(s)) {
                            return Ok(ThfExpr::Const(p.name().to_string()));
                        }
                    }
                }
                let sig = self
                    .ho_signature_scoped(sym.id(), ctx.scope)
                    .ok_or(ThfDrop::MixedVarSort)?;
                if sig.arrow_sort(args.len()) != *sort {
                    return Err(ThfDrop::MixedVarSort);
                }
                let name = self.thf_rel_name(sym, args.len(), &sig);
                decls.ensure(&name, sort.clone());
                Ok(ThfExpr::Const(name))
            }
            _ => Err(ThfDrop::MixedVarSort),
        }
    }

    /// A term at `expected` sort (THF arithmetic; `actual` is its inferred
    /// sort): a numeral is written at `expected`, a narrower numeric term is
    /// widened with `$to_real` / `$to_rat`.  Both `None` without arithmetic.
    fn thf_term_at(
        &self,
        el: &Element,
        expected: Option<Sort>,
        actual: Option<Sort>,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        if ctx.arith {
            match el {
                Element::Literal(Literal::Number(n)) => {
                    return Ok(ThfExpr::Const(thf_numeral(n, expected)));
                }
                Element::Symbol(sym) => {
                    if let Some(v) = numeric_constant_value(&sym.name()) {
                        return Ok(thf_widen(
                            ThfExpr::Const(thf_numeral(v, expected)),
                            numeric_literal_sort(v),
                            expected.unwrap_or(Sort::Real),
                        ));
                    }
                    if !self.semantic.is_relation_scoped(sym.id(), ctx.scope) {
                        if let Some(sort) = self.typed_constant_sort(sym.id(), ctx.scope) {
                            let name = sym.tptp_sym_name();
                            decls.ensure(&name, HoSort::from(sort));
                            let t = ThfExpr::Const(name);
                            return Ok(match expected {
                                Some(exp) => thf_widen(t, sort, exp),
                                None => t,
                            });
                        }
                    }
                }
                _ => {}
            }
            let t = self.thf_term_plain(el, ctx, decls)?;
            return Ok(match (expected, actual) {
                (Some(exp), Some(act)) => thf_widen(t, act, exp),
                _ => t,
            });
        }
        self.thf_term_plain(el, ctx, decls)
    }

    fn thf_term_plain(
        &self,
        el: &Element,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        match el {
            Element::Variable { id, is_row, .. } => {
                if *is_row {
                    return Err(ThfDrop::RowVariable);
                }
                if matches!(ctx.vars.get(id), Some(HoSort::O | HoSort::Fn(..))) {
                    // Used as a formula, or applied, elsewhere but as an
                    // individual here.
                    return Err(ThfDrop::MixedVarSort);
                }
                Ok(ThfExpr::Var(self.thf_var_index(el)?))
            }
            Element::Literal(Literal::Number(n)) => {
                // FOF parity: numbers hide as opaque `$i` constants.
                let safe = n.replace('.', "_").replace('-', "neg_");
                let name = format!("n__{safe}");
                decls.ensure(&name, HoSort::I);
                Ok(ThfExpr::Const(name))
            }
            Element::Literal(lit @ Literal::Str(s)) => {
                let inner = s
                    .strip_prefix('"')
                    .and_then(|x| x.strip_suffix('"'))
                    .unwrap_or(s);
                let mut needs_hash = false;
                let safe: String = inner
                    .chars()
                    .take(48)
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '_' {
                            c
                        } else {
                            needs_hash = true;
                            '_'
                        }
                    })
                    .collect();
                let name = if needs_hash {
                    format!("str__{safe}_{:08x}", lit.hash())
                } else {
                    format!("str__{safe}")
                };
                decls.ensure(&name, HoSort::I);
                Ok(ThfExpr::Const(name))
            }
            Element::Symbol(sym) => {
                let id = sym.id();
                let name = if self.semantic.is_relation_scoped(id, ctx.scope) {
                    // Dual constant: a relation used as an individual value.
                    sym.tptp_mention_name()
                } else {
                    sym.tptp_sym_name()
                };
                decls.ensure(&name, HoSort::I);
                Ok(ThfExpr::Const(name))
            }
            Element::Sub(sid) => self.thf_sub_term(*sid, ctx, decls),
            Element::Op(_) => Err(ThfDrop::UnsupportedHead),
        }
    }

    /// A sub-sentence in term position: a function application, or the
    /// `KappaFn` lambda former.
    fn thf_sub_term(
        &self,
        sid: SentenceId,
        ctx: &ThfCtx<'_>,
        decls: &mut ThfDecls,
    ) -> Result<ThfExpr, ThfDrop> {
        let sentence = self
            .semantic
            .syntactic
            .sentence(sid)
            .ok_or(ThfDrop::MissingSentence)?;
        let head = match sentence.elements.first() {
            Some(Element::Symbol(sym)) => sym,
            _ => return Err(ThfDrop::UnsupportedHead),
        };
        if let Some(id) = assignment_var(&sentence) {
            if let Some(HoSort::Fn(..)) = ctx.vars.get(&id) {
                return self.thf_var_app(&sentence.elements[1..], ctx, decls);
            }
        }

        // (KappaFn ?V body) -> LAMBDA-LIFTED: a fresh defined predicate
        // `kdef_<sid>` closed over the body's captured variables,
        //   usage:      (s__KappaFn @ (kdef_<sid> @ captured…))
        //   definition: ![captured…, V]: (kdef_<sid> @ captured… @ V) <=> body
        // (Vampire 5.0.1 handles the lifted applicative form directly;
        // explicit `^`-lambdas defeat its calculus — measured.)
        if head.name().as_ref() == KAPPA_FN {
            let (binder_id, binder_idx) = match sentence.elements.get(1) {
                Some(Element::Variable {
                    id,
                    var_index,
                    is_row: false,
                    ..
                }) => (*id, *var_index),
                _ => return Err(ThfDrop::UnsupportedHead),
            };
            let body_el = sentence.elements.get(2).ok_or(ThfDrop::UnsupportedHead)?;
            let body = self.thf_child_formula(body_el, ctx, decls)?;

            // Captured variables: the body's vars minus the binder, in
            // var_index order (deterministic).
            let mut body_vars: HashMap<SymbolId, u32> = HashMap::new();
            if let Element::Sub(bsid) = body_el {
                self.semantic.syntactic.collect_vars(*bsid, &mut body_vars);
            } else if let Element::Variable { id, var_index, .. } = body_el {
                body_vars.insert(*id, *var_index);
            }
            body_vars.remove(&binder_id);
            let mut captured: Vec<(SymbolId, u32)> =
                body_vars.iter().map(|(k, v)| (*k, *v)).collect();
            captured.sort_by_key(|&(_, idx)| idx);

            // `sid` is content-addressed, so the lifted name is stable across
            // cache refills.
            let kdef = format!("kdef_{sid}");
            // A captured formula variable (`(KappaFn ?X ?FORMULA)`) is `$o`.
            let captured_sorts: Vec<HoSort> = captured
                .iter()
                .map(|&(id, _)| binder_sort(ctx.vars, ctx.nums, id))
                .collect();
            let mut kdef_args = captured_sorts.clone();
            kdef_args.push(HoSort::I);
            decls.ensure(&kdef, HoSort::curry(&kdef_args, HoSort::O));
            decls.ensure(
                &head.tptp_sym_name(),
                HoSort::Fn(
                    Box::new(HoSort::Fn(Box::new(HoSort::I), Box::new(HoSort::O))),
                    Box::new(HoSort::I),
                ),
            );

            // Definition axiom (self-closed over captured + binder).
            let mut def_args: Vec<ThfExpr> =
                captured.iter().map(|&(_, idx)| ThfExpr::Var(idx)).collect();
            def_args.push(ThfExpr::Var(binder_idx));
            let lhs = ThfExpr::apply(ThfExpr::Const(kdef.clone()), def_args);
            let mut def = ThfExpr::Iff(Box::new(lhs), Box::new(body));
            def = ThfExpr::Forall(binder_idx, HoSort::I, Box::new(def));
            for (&(_, idx), sort) in captured.iter().zip(captured_sorts).rev() {
                def = ThfExpr::Forall(idx, sort, Box::new(def));
            }
            decls.defs.push(def);

            // Usage: KappaFn applied to the (partially applied) definition.
            let partial = ThfExpr::apply(
                ThfExpr::Const(kdef),
                captured.iter().map(|&(_, idx)| ThfExpr::Var(idx)).collect(),
            );
            return Ok(ThfExpr::App(
                Box::new(ThfExpr::Const(head.tptp_sym_name())),
                Box::new(partial),
            ));
        }

        let args = &sentence.elements[1..];
        let sig = self.ho_signature_scoped(head.id(), ctx.scope);
        if ctx.arith {
            return match sig {
                Some(sig) if sig.ret.is_some() => {
                    let ret = sig.ret.clone();
                    self.thf_numeric_call(head, args, &sig, ret, ctx, decls)
                }
                Some(_) => Err(ThfDrop::FormulaInTermPosition),
                None => self.thf_numeric_call(
                    head,
                    args,
                    &HoSignature {
                        args: Vec::new(),
                        ret: Some(HoSort::I),
                    },
                    Some(HoSort::I),
                    ctx,
                    decls,
                ),
            };
        }
        match sig {
            Some(sig) if sig.ret.is_some() => {
                let name = self.thf_rel_name(head, args.len(), &sig);
                decls.ensure(&name, sig.arrow_sort(args.len()));
                let mut lowered = Vec::with_capacity(args.len());
                for (i, el) in args.iter().enumerate() {
                    let e = if sig.args.get(i) == Some(&HoSort::O) {
                        self.thf_child_formula(el, ctx, decls)?
                    } else {
                        self.thf_term(el, ctx, decls)?
                    };
                    lowered.push(e);
                }
                Ok(ThfExpr::apply(ThfExpr::Const(name), lowered))
            }
            // A predicate application is a `$o` expression — ill-sorted in a
            // `$i` position.
            Some(_) => Err(ThfDrop::FormulaInTermPosition),
            // Undeclared head in term position: treat as an untyped `$i`
            // function application (FOF parity for session-local functions).
            None => {
                let name = self.rel_name(head, args.len());
                decls.ensure(
                    &name,
                    HoSort::curry(&vec![HoSort::I; args.len()], HoSort::I),
                );
                let mut lowered = Vec::with_capacity(args.len());
                for el in args {
                    lowered.push(self.thf_term(el, ctx, decls)?);
                }
                Ok(ThfExpr::apply(ThfExpr::Const(name), lowered))
            }
        }
    }

    fn thf_var_index(&self, el: &Element) -> Result<u32, ThfDrop> {
        match el {
            Element::Variable { var_index, .. } => Ok(*var_index),
            _ => Err(ThfDrop::UnsupportedHead),
        }
    }
}

/// Rewrite every variable index in `e` through `map` (indices absent from the
/// map are unchanged) — the THF analog of `remap_formula_vars`, for conjoining
/// separately-lowered conjecture roots whose per-root index spaces collide.
#[cfg(feature = "external-prover")]
fn remap_thf_vars(e: &mut ThfExpr, map: &HashMap<u32, u32>) {
    match e {
        ThfExpr::Var(v) => {
            if let Some(&g) = map.get(v) {
                *v = g;
            }
        }
        ThfExpr::Const(_) | ThfExpr::True | ThfExpr::False => {}
        ThfExpr::App(a, b) | ThfExpr::Imp(a, b) | ThfExpr::Iff(a, b) | ThfExpr::Eq(a, b) => {
            remap_thf_vars(a, map);
            remap_thf_vars(b, map);
        }
        ThfExpr::Not(a) => remap_thf_vars(a, map),
        ThfExpr::And(es) | ThfExpr::Or(es) => {
            for x in es {
                remap_thf_vars(x, map);
            }
        }
        ThfExpr::Lam(v, _, b) | ThfExpr::Forall(v, _, b) | ThfExpr::Exists(v, _, b) => {
            if let Some(&g) = map.get(v) {
                *v = g;
            }
            remap_thf_vars(b, map);
        }
    }
}

// -- problem assembly -----------------------------------------------------------

/// `sids` with the hypotheses (`seed_sids`) first, each group in its order.
#[cfg(feature = "external-prover")]
pub(crate) fn hypotheses_first(sids: &[SentenceId], seed_sids: &[SentenceId]) -> Vec<SentenceId> {
    let seeds: HashSet<SentenceId> = seed_sids.iter().copied().collect();
    let (mut first, rest): (Vec<_>, Vec<_>) = sids.iter().partition(|s| seeds.contains(s));
    first.extend(rest);
    first
}

impl TranslationLayer {
    /// Assemble a complete THF [`HoProblem`] from a pre-selected axiom set
    /// plus a conjecture — the THF sibling of `assemble_problem`.  Reuses the
    /// same synthetic-eligibility scan (rewrite replacements + per-problem
    /// predicate-variable instantiation) on the sid set, then lowers through
    /// the `formulas_thf` cache.
    ///
    /// When `KappaFn` occurs anywhere in the problem, the comprehension axiom
    /// connecting it to `instance` is appended:
    ///   `![P: $i > $o, X: $i]: (instance @ X @ (KappaFn @ P)) <=> (P @ X)`.
    #[cfg(feature = "external-prover")]
    pub(crate) fn assemble_problem_thf(
        &self,
        axiom_sids: &[SentenceId],
        seed_sids: &[SentenceId],
        conjecture: &[SentenceId],
        query_scope: Option<Scope>,
    ) -> (HoProblem, Vec<SentenceId>) {
        let sids = self.prepare_problem_sids(axiom_sids, seed_sids, conjecture, query_scope);

        // Prewarm the per-sentence cache in parallel (read-only vs `self`).
        #[cfg(feature = "parallel")]
        {
            use rayon::prelude::*;
            sids.par_iter().for_each(|&sid| {
                let _ = self.formula_thf(sid);
            });
        }

        let mut problem = HoProblem::new();
        let mut sid_map: Vec<SentenceId> = Vec::new();
        let mut dropped = 0usize;
        // The conjecture's declarations, then the hypotheses', take precedence:
        // an axiom declaring one of their constants at another sort is dropped.
        let conj = self.lower_conjecture_thf(conjecture, query_scope);
        if let Some(cf) = &conj {
            for d in &cf.decls {
                problem.declare(d.clone());
            }
        }
        for &sid in &hypotheses_first(&sids, seed_sids) {
            match self.formula_thf(sid) {
                ThfEntry::Formula(cf) if !problem.declares_consistently(&cf.decls) => {
                    dropped += 1;
                    crate::log!(
                        Debug,
                        "sigmakee_rs_core::trans",
                        format!("thf: dropped sid {sid}: conflicting declaration")
                    );
                }
                ThfEntry::Formula(cf) => {
                    for d in cf.decls {
                        problem.declare(d);
                    }
                    problem.with_axiom(cf.expr);
                    sid_map.push(sid);
                    for def in cf.defs {
                        problem.with_axiom(def);
                        sid_map.push(sid); // named kb_<sid>_v<n> by the assembler
                    }
                }
                ThfEntry::Dropped(reason) => {
                    dropped += 1;
                    crate::log!(
                        Debug,
                        "sigmakee_rs_core::trans",
                        format!("thf: dropped sid {sid}: {reason:?}")
                    );
                }
            }
        }
        if dropped > 0 {
            crate::log!(
                Debug,
                "sigmakee_rs_core::trans",
                format!(
                    "thf: {dropped} of {} selected sentences dropped",
                    sids.len()
                )
            );
        }

        // Conjecture (multi-root conjunction, existential wrap).
        if let Some(cf) = conj {
            for d in cf.decls {
                problem.declare(d);
            }
            for def in cf.defs {
                problem.with_axiom(def);
                sid_map.push(*conjecture.first().unwrap_or(&0));
            }
            problem.conjecture(cf.expr);
        }

        // Epistemic conjunction distribution (the K-axiom fragment) for the
        // regular epistemic operators, when present: SUMO's `knows`/`believes`
        // are idealized (consequence-closed) attitudes, and without at least
        // conjunction distribution `knows(a, p ∧ q) ⊢ knows(a, p)` is
        // INVALID for an uninterpreted `$o > $o` operator (a countermodel
        // assigns the operator by truth-value).  Mirrors the tinySUMO THF
        // theory used by SigmaKEE's experiments.
        for rel in ["s__knows", "s__believes"] {
            if problem.decls().iter().any(|d| d.name == rel) {
                // ![A:$i, P:$o, Q:$o]: (rel @ A @ (P & Q)) => ((rel @ A @ P) & (rel @ A @ Q))
                let app = |arg: ThfExpr| {
                    ThfExpr::apply(ThfExpr::Const(rel.to_string()), vec![ThfExpr::Var(0), arg])
                };
                let lhs = app(ThfExpr::And(vec![ThfExpr::Var(1), ThfExpr::Var(2)]));
                let rhs = ThfExpr::And(vec![app(ThfExpr::Var(1)), app(ThfExpr::Var(2))]);
                let ax = ThfExpr::Forall(
                    0,
                    HoSort::I,
                    Box::new(ThfExpr::Forall(
                        1,
                        HoSort::O,
                        Box::new(ThfExpr::Forall(
                            2,
                            HoSort::O,
                            Box::new(ThfExpr::Imp(Box::new(lhs), Box::new(rhs))),
                        )),
                    )),
                );
                problem.with_axiom(ax);
            }
        }

        // KappaFn comprehension, when the lambda former is in play.
        if problem
            .decls()
            .iter()
            .any(|d| d.name == format!("s__{KAPPA_FN}"))
        {
            let inst = ThfConst {
                name: "s__instance".to_string(),
                sort: HoSort::curry(&[HoSort::I, HoSort::I], HoSort::O),
            };
            problem.declare(inst);
            // ![X0: $i > $o]: ![X1: $i]:
            //   (s__instance @ X1 @ (s__KappaFn @ X0)) <=> (X0 @ X1)
            let p = || ThfExpr::Var(0);
            let x = || ThfExpr::Var(1);
            let lhs = ThfExpr::apply(
                ThfExpr::Const("s__instance".into()),
                vec![
                    x(),
                    ThfExpr::App(
                        Box::new(ThfExpr::Const(format!("s__{KAPPA_FN}"))),
                        Box::new(p()),
                    ),
                ],
            );
            let rhs = ThfExpr::App(Box::new(p()), Box::new(x()));
            let body = ThfExpr::Iff(Box::new(lhs), Box::new(rhs));
            let ax = ThfExpr::Forall(
                0,
                HoSort::Fn(Box::new(HoSort::I), Box::new(HoSort::O)),
                Box::new(ThfExpr::Forall(1, HoSort::I, Box::new(body))),
            );
            problem.with_axiom(ax);
            // No sid_map entry: the assembler names trailing unmapped axioms kb_anon_<i>.
        }

        (problem, sid_map)
    }
}

#[cfg(all(test, feature = "external-prover"))]
mod tests {
    use super::*;
    use crate::semantics::SemanticLayer;
    use crate::syntactic::SyntacticLayer;

    const SIGNATURES: &str = "
        (subclass BinaryPredicate Predicate) (subclass Predicate Relation)
        (subclass UnaryFunction Function) (subclass BinaryFunction Function)
        (subclass Function Relation) (subclass Formula Sentence)
        (subclass Integer RationalNumber) (subclass RationalNumber RealNumber)
        (subclass RealNumber Number) (subclass Number Quantity)
        (instance holdsDuring BinaryPredicate) (domain holdsDuring 1 TimePosition) (domain holdsDuring 2 Formula)
        (instance lessThan BinaryPredicate) (domain lessThan 1 Quantity) (domain lessThan 2 Quantity)
        (instance AdditionFn BinaryFunction) (domain AdditionFn 1 Quantity) (domain AdditionFn 2 Quantity) (range AdditionFn Quantity)
        (instance YearFn UnaryFunction) (domain YearFn 1 Integer) (range YearFn TimeInterval)
        (instance attends BinaryPredicate) (domain attends 1 Human) (domain attends 2 Event)
    ";

    fn make_trans(extra: &str, arith: bool) -> TranslationLayer {
        let mut syn = SyntacticLayer::default();
        syn.load_kif(&format!("{SIGNATURES}\n{extra}"), "t");
        let t = TranslationLayer::new(SemanticLayer::new(syn));
        t.set_thf_arith(arith);
        t
    }

    fn root_with(t: &TranslationLayer, marker: &str) -> SentenceId {
        let syn = &t.semantic.syntactic;
        let id = syn.sym_id(marker).expect("marker symbol");
        syn.root_sids()
            .into_iter()
            .find(|&sid| syn.sentence_symbols(sid).contains(&id))
            .unwrap_or_else(|| panic!("no root mentions {marker}"))
    }

    fn thf_of(t: &TranslationLayer, marker: &str) -> ThfCached {
        match t.lower_root_thf(root_with(t, marker)) {
            ThfEntry::Formula(c) => c,
            ThfEntry::Dropped(d) => panic!("dropped: {d:?}"),
        }
    }

    /// The root whose lowering contains `needle`, and that lowering.
    fn thf_containing(t: &TranslationLayer, needle: &str) -> ThfCached {
        t.semantic
            .syntactic
            .root_sids()
            .into_iter()
            .find_map(|sid| match t.lower_root_thf(sid) {
                ThfEntry::Formula(c) if c.expr.thf().contains(needle) => Some(c),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no root lowers to text containing {needle}"))
    }

    fn sort_of(c: &ThfCached, name: &str) -> String {
        c.decls
            .iter()
            .find(|d| d.name == name)
            .map(|d| d.sort.thf())
            .unwrap_or_else(|| panic!("{name} not declared: {:?}", c.decls))
    }

    #[test]
    fn a_kappa_over_a_formula_variable_types_it_as_a_formula() {
        let t = make_trans(
            "(instance KappaFn BinaryFunction) (domain KappaFn 2 Formula) (range KappaFn Entity) \
             (=> (equal (KappaFn ?X ?F) ?C) (instance ?C Entity))",
            false,
        );
        let c = thf_containing(&t, "(s__KappaFn @");
        let kdef = c
            .decls
            .iter()
            .find(|d| d.name.starts_with("kdef_"))
            .expect("a lifted kappa definition");
        assert_eq!(kdef.sort.thf(), "$o > $i > $o");
        let def = c.defs.first().expect("its definition axiom").thf();
        assert!(
            def.contains(": $o]"),
            "captured formula variable not $o: {def}"
        );
    }

    #[test]
    fn equated_variables_are_individuals() {
        let t = make_trans(
            "(=> (attends ?P ?E) (exists (?Q) (and (equal ?Q ?P) (attends ?Q ?E))))",
            false,
        );
        let c = thf_containing(&t, "(? [");
        let text = c.expr.thf();
        assert!(text.contains("(? [X2: $i]"), "{text}");
        assert!(text.contains("(X2 = X0)"), "{text}");
    }

    #[test]
    fn formula_valued_equalities_type_at_o() {
        let t = make_trans(
            "(instance PremisesFn UnaryFunction) (range PremisesFn Formula)
             (=> (attends ?P ?E) (equal ?F (PremisesFn ?P)))
             (=> (attends ?P ?E) (equal (PremisesFn ?P) Bob))",
            false,
        );
        let c = thf_containing(&t, "(X");
        assert!(c.expr.thf().contains("! [X2: $o]"), "{}", c.expr.thf());
        let mismatched = t
            .semantic
            .syntactic
            .root_sids()
            .into_iter()
            .filter(|&sid| {
                t.lower_root_thf(sid) == ThfEntry::Dropped(ThfDrop::FormulaInTermPosition)
            })
            .count();
        assert_eq!(mismatched, 1);
    }

    #[test]
    fn a_predicate_variable_is_applied_at_its_arrow_sort() {
        let t = make_trans("(=> (attends ?A ?E) (?R ?A ?E))", false);
        let text = thf_containing(&t, "(s__attends @").expr.thf();
        assert!(text.contains(": $i > $i > $o]"), "{text}");
        assert!(text.contains("(X2 @ X0 @ X1)"), "{text}");
    }

    #[test]
    fn a_function_variable_takes_its_sort_from_arithmetic() {
        let t = make_trans(
            "(instance AssignmentFn Function)
             (=> (attends ?A ?E) (lessThan 3 (AssignmentFn ?F 2)))",
            true,
        );
        let text = thf_containing(&t, "(s__attends @").expr.thf();
        assert!(text.contains(": $int > $int]"), "{text}");
        assert!(text.contains("($less @ 3 @ (X2 @ 2))"), "{text}");
    }

    #[test]
    fn a_predicate_variable_can_equal_an_interpreted_comparison() {
        let t = make_trans(
            "(=> (attends ?A ?E) (=> (equal ?P lessThan) (?P 1 2)))",
            true,
        );
        let text = thf_containing(&t, "(s__attends @").expr.thf();
        assert!(text.contains("(X2 = $less)"), "{text}");
        assert!(text.contains(": $int > $int > $o]"), "{text}");
    }

    #[test]
    fn a_variable_applied_and_used_as_an_individual_is_dropped() {
        let t = make_trans("(=> (attends ?R ?E) (?R ?E))", false);
        let dropped = t
            .semantic
            .syntactic
            .root_sids()
            .into_iter()
            .filter(|&sid| t.lower_root_thf(sid) == ThfEntry::Dropped(ThfDrop::MixedVarSort))
            .count();
        assert_eq!(dropped, 1);
    }

    #[test]
    fn other_arity_uses_get_their_own_constant() {
        let t = make_trans("(=> (attends ?A ?B ?C) (instance ?A Human))", false);
        let c = thf_containing(&t, "s__attends__3");
        assert_eq!(sort_of(&c, "s__attends__3"), "$i > $i > $i > $o");
    }

    #[test]
    fn numbers_stay_opaque_without_arithmetic() {
        let t = make_trans("(holdsDuring (YearFn 2025) (attends Bob Meeting))", false);
        let c = thf_of(&t, "Meeting");
        let text = c.expr.thf();
        assert!(text.contains("(s__YearFn @ n__2025)"), "{text}");
        assert_eq!(sort_of(&c, "n__2025"), "$i");
    }

    #[test]
    fn time_functions_take_integer_arguments() {
        let t = make_trans("(holdsDuring (YearFn 2025) (attends Bob Meeting))", true);
        let c = thf_of(&t, "Meeting");
        let text = c.expr.thf();
        assert!(text.contains("(s__YearFn__1InFn @ 2025)"), "{text}");
        assert_eq!(sort_of(&c, "s__YearFn__1InFn"), "$int > $i");
        // holdsDuring keeps its `$i` time and `$o` formula positions.
        assert_eq!(sort_of(&c, "s__holdsDuring"), "$i > $o > $o");
        assert!(!c.decls.iter().any(|d| d.name.starts_with("n__")), "{c:?}");
    }

    #[test]
    fn arithmetic_maps_to_interpreted_symbols() {
        let t = make_trans(
            "(=> (instance ?Y Integer) (lessThan (AdditionFn ?Y 1) (AdditionFn ?Y Two)))
             (instance Two Integer)",
            true,
        );
        let c = thf_containing(&t, "$less");
        let text = c.expr.thf();
        assert!(text.contains("(! [X0: $int]"), "{text}");
        assert!(
            text.contains("($less @ ($sum @ X0 @ 1) @ ($sum @ X0 @ s__Two))"),
            "{text}"
        );
        assert_eq!(sort_of(&c, "s__Two"), "$int");
        assert!(!c.decls.iter().any(|d| d.name.starts_with('$')), "{c:?}");
    }

    #[test]
    fn narrower_terms_widen() {
        let t = make_trans(
            "(lessThan 1 2.5)
             (=> (instance ?N Integer) (lessThan ?N Half))
             (instance Half RealNumber)",
            true,
        );
        let g = thf_containing(&t, "2.5");
        assert_eq!(g.expr.thf(), "($less @ 1.0 @ 2.5)");
        let text = thf_containing(&t, "s__Half)").expr.thf();
        assert!(
            text.contains("($less @ ($to_real @ X0) @ s__Half)"),
            "{text}"
        );
    }

    #[test]
    fn numeric_and_individual_equality_is_dropped() {
        let t = make_trans("(equal (YearFn 2025) 3)", true);
        let dropped = t
            .semantic
            .syntactic
            .root_sids()
            .into_iter()
            .filter(|&sid| t.lower_root_thf(sid) == ThfEntry::Dropped(ThfDrop::NumericSortClash))
            .count();
        assert_eq!(dropped, 1);
    }

    #[test]
    fn unsortable_term_equal_to_a_number_is_dropped() {
        // `undeclaredFn` is no function in this scope: its application is `$i`.
        let t = make_trans("(=> (attends ?P ?E) (equal (undeclaredFn ?P) 3))", true);
        let dropped = t
            .semantic
            .syntactic
            .root_sids()
            .into_iter()
            .filter(|&sid| t.lower_root_thf(sid) == ThfEntry::Dropped(ThfDrop::NumericSortClash))
            .count();
        assert_eq!(dropped, 1);
    }

    #[test]
    fn switching_arithmetic_relowers() {
        let t = make_trans("(holdsDuring (YearFn 2025) (attends Bob Meeting))", false);
        let sid = root_with(&t, "Meeting");
        let ThfEntry::Formula(before) = t.formula_thf(sid) else {
            panic!("dropped")
        };
        assert!(before.expr.thf().contains("n__2025"));
        t.set_thf_arith(true);
        let ThfEntry::Formula(after) = t.formula_thf(sid) else {
            panic!("dropped")
        };
        assert!(after.expr.thf().contains("@ 2025)"), "{}", after.expr.thf());
    }
}
