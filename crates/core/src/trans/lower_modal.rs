// crates/core/src/trans/lower_modal.rs
//
// Modal (Kripke, possible-worlds) THF -- the `--modal` variant of the THF
// translation, a port of SigmaKEE's `Modals.java`.
//
// It is a transformation of the plain THF lowering (`lower_thf.rs`), which
// already types every Formula argument `$o`; nothing is lowered twice.  The
// transformation threads a world through each expression:
//
//   * a modal operator occurrence `(knows A F)` at world W becomes
//       (s__modalHolds2 @ s__knows__m @ A @ W)
//       & ![V: w]: (s__accreln2 @ s__knows__m @ A @ W @ V) => F@V
//     and `(modalAttribute F M)` becomes the same over `s__accreln1 @ M`;
//     a derived modality (`MODAL_DERIVED`) uses its base's relation:
//     Possibility and Permission are diamonds,
//       ?[V: w]: (s__accreln1 @ s__Obligation @ W @ V) & F@V,
//     and Prohibition is the box of the negation (standard deontic logic);
//   * a neighborhood operator or modality (`MODAL_NEIGHBORHOOD`: doubts,
//     Likely) has no relation: `(doubts A F)` relates A to the proposition
//     F (s__neighborhood2 @ s__doubts__m @ A @ P @ W), and
//     `(modalAttribute F Likely)` says the proposition F is in
//     Likely's neighborhood, (s__neighborhood1 @ s__Likely @ P @ W) for the
//     P with P@V <=> F@V, and Unlikely is Likely of the negation.  Its
//     axioms are explicit (consistency, monotonicity), and two Likely
//     formulas need not be Likely together;
//   * every non-rigid relation and function gets W as an extra last
//     argument, and its declared sort gains `w` before the result;
//   * a formula argument of any other relation or function is a name, an
//     individual: `s__fmla_<hash>` applied to the formula's free variables,
//     defined by ![x..., V: w]: (s__holds @ (name @ x...) @ V) <=> F@V;
//   * a formula variable ranges over names (`$i`) and is true at W through
//     `(s__holds @ ?F @ W)`, and a propositional constant `X__o` likewise;
//   * a KB axiom, or a hypothesis with free variables (a rule), holds in
//     every world (its world is universally quantified); a hypothesis with
//     none (a fact about the situation: ground, or existential) holds at
//     the actual world `s__CW`, where the conjecture is evaluated.
//
// Problem assembly adds the declarations and, for each operator or modality
// the problem uses, the frame axioms of its modal system (`trans/modal.rs`).
//
// Deliberate differences from Modals.java (documented in README.md):
//   1. every modal occurrence gets a fresh world (Java numbered worlds by
//      nesting depth, so sibling modals shared one -- unsound under `not`);
//   2. the conjecture and the hypotheses that are facts are evaluated at
//      `s__CW`, rules and KB axioms in all worlds (Java declared CW but
//      never used it, and made every assertion true in every world, so a
//      fact -- "Smith entered Area 51" -- contradicted any obligation not
//      to: the serial obligation relation reaches a world where it is met);
//   3. modal systems are configurable, and fixed where Java's made beliefs,
//      desires and `holdsDuring` factive (T): `believes` is D, the other
//      attitudes and `holdsDuring` are K; Possibility, Permission and
//      Prohibition are defined over Necessity's and Obligation's relations
//      (diamond, diamond, box of the negation) instead of each having an
//      unrelated relation of its own -- with Java's encoding SUMO's
//      "a prohibited formula is not permitted" axiom is inconsistent;
//   4. propositional constants are declared;
//   5. which argument is the formula comes from SUMO's domain declarations
//      (Java assumed the last one, reversing `describes`), and the operators
//      are the configured higher-order relations with one formula argument;
//   6. formula predicates outside those lists (`entails`,
//      `causesProposition`, `increasesLikelihood`, `ProbabilityFn`) stay
//      ordinary relations, of formula names: SUMO's formula arguments are
//      hyperintensional.  With truth values any two formulas true together
//      would be one argument, and with propositions (sets of worlds) any two
//      impossible ones, either of which refutes the irreflexive
//      `increasesLikelihood` (by WMD.kif);
//      attitudes that are not closed under consequence (`doubts`) are
//      neighborhood operators: a box holds of every tautology, so SUMO's
//      "one does not believe what one doubts" would be inconsistent, and a
//      relation on the formula's truth value would equate doubting any two
//      formulas with the same truth value;
//   7. modalities are individuals (`$i`), not a separate sort, so axioms
//      quantifying over a modality (`(modalAttribute ?F ?M)`) still type;
//   8. `cooccur` is spelled correctly in the rigid-relation list;
//   9. each occurrence carries a guard atom (`s__modalHoldsK`) besides its
//      box: a pure box holds of every tautology for EVERY argument, so a
//      SUMO axiom with a modal antecedent -- e.g. the typing axiom
//      (=> (confersNorm ?E ?NORM ?F) (instance ?NORM ObjectiveNorm)) --
//      would apply to every individual and make the KB inconsistent.  A
//      positive occurrence in the conjecture has no guard: it asks whether
//      the box holds (so a necessity that follows from the semantics, such
//      as the necessity of a rigid identity, is provable), and axioms and
//      facts are unaffected;
//  10. Likely and Unlikely have neighborhood semantics, with consistency
//      and monotonicity but no aggregation (Java: two unrelated reflexive
//      boxes, so a Likely formula was true, and Likely formulas were Likely
//      together).

// Problem assembly (frame and neighborhood axioms, facts at the actual
// world) exists only with the external provers.
#![cfg_attr(not(feature = "external-prover"), allow(dead_code))]

use std::collections::{BTreeSet, HashMap, HashSet};

#[cfg(feature = "external-prover")]
use crate::semantics::types::Scope;
#[cfg(feature = "external-prover")]
use crate::trans::ir::HoProblem;
#[cfg(feature = "external-prover")]
use crate::trans::ir::WORLD_SORT;
use crate::trans::ir::{HoSort, ThfConst, ThfExpr};
use crate::trans::lower_thf::{ThfCached, ThfDrop, ThfEntry};
use crate::trans::modal::{
    access_atom, accessibility, base_constant, guard_atom, holds_guard, holds_relation,
    neighborhood_atom, neighborhood_relation, operator_individual, proposition_sort, Derived,
    ModalVocab, ACTUAL_WORLD, FORMULA_NAME_PREFIX, HOLDS, MODAL_ATTRIBUTE, NEIGHBORHOOD,
};
#[cfg(feature = "external-prover")]
use crate::trans::modal::{frame_axiom, neighborhood_axiom};
#[cfg(feature = "external-prover")]
use crate::trans::symbol::M;
use crate::trans::TranslationLayer;
use crate::SentenceId;

/// Where a lowered formula is evaluated.
#[derive(Clone, Copy)]
enum World {
    /// In every world (axioms): the world is universally quantified.
    All,
    /// At the actual world [`ACTUAL_WORLD`] (a fact).
    Actual,
    /// At the actual world, as the conjecture: its positive modal
    /// occurrences carry no guard.
    Conjecture,
}

/// How a modal operator's arguments map onto its accessibility relation.
enum ModalKind {
    /// `(modalAttribute F M)`: formula first, modality second.
    Attribute,
    /// One formula argument at `slot`; the others are parameters.
    Operator { slot: usize, params: usize },
}

/// The polarity of a subformula: positive, negative, or both (under `<=>`,
/// or as an argument of a relation).
#[derive(Clone, Copy, PartialEq)]
enum Polarity {
    Pos,
    Neg,
    Both,
}

impl Polarity {
    fn flip(self) -> Self {
        match self {
            Polarity::Pos => Polarity::Neg,
            Polarity::Neg => Polarity::Pos,
            Polarity::Both => Polarity::Both,
        }
    }
}

struct Modalizer<'a> {
    vocab: &'static ModalVocab,
    /// Lowering the conjecture: a positive modal occurrence there is proved
    /// by its box alone (see deviation 9).
    conjecture: bool,
    polarity: Polarity,
    /// The plain-THF declared sort of each constant in the formula.
    sorts: HashMap<&'a str, &'a HoSort>,
    /// Plain-THF sorts of the quantified variables in scope.
    binders: HashMap<u32, HoSort>,
    next_var: u32,
    /// Definitions of the formula names introduced so far, by name:
    /// `![x..., V: w]: (s__holds @ (name @ x...) @ V) <=> F@V`.
    defs: Vec<(String, ThfExpr)>,
    added: Vec<ThfConst>,
    added_names: HashSet<String>,
}

impl<'a> Modalizer<'a> {
    fn new(cached: &'a ThfCached) -> Self {
        Self {
            vocab: ModalVocab::get(),
            conjecture: false,
            polarity: Polarity::Pos,
            sorts: cached
                .decls
                .iter()
                .map(|d| (d.name.as_str(), &d.sort))
                .collect(),
            binders: HashMap::new(),
            next_var: max_var(&cached.expr).map_or(0, |v| v + 1),
            defs: Vec::new(),
            added: Vec::new(),
            added_names: HashSet::new(),
        }
    }

    fn fresh(&mut self) -> u32 {
        let v = self.next_var;
        self.next_var += 1;
        v
    }

    /// Walk `e` at world `w` with polarity `p`.
    fn walk_at(&mut self, p: Polarity, e: &ThfExpr, w: &ThfExpr) -> Result<ThfExpr, ThfDrop> {
        let saved = std::mem::replace(&mut self.polarity, p);
        let out = self.walk(e, w);
        self.polarity = saved;
        out
    }

    fn declare(&mut self, c: ThfConst) {
        if self.added_names.insert(c.name.clone()) {
            self.added.push(c);
        }
    }

    /// The modal reading of constant `name`, judged from its plain-THF sort.
    fn modal_kind(&self, name: &str) -> Option<ModalKind> {
        if !self.vocab.is_operator(name) {
            return None;
        }
        let (args, ret) = self.sorts.get(name)?.uncurry();
        if ret != HoSort::O {
            return None;
        }
        if base_constant(name) == format!("s__{MODAL_ATTRIBUTE}") {
            return (args == [HoSort::O, HoSort::I]).then_some(ModalKind::Attribute);
        }
        let slots: Vec<usize> = (0..args.len()).filter(|&i| args[i] == HoSort::O).collect();
        let params = args.len().checked_sub(1)?;
        match slots.as_slice() {
            [slot] if (1..=2).contains(&params) && args.iter().all(|s| *s != HoSort::W) => {
                Some(ModalKind::Operator {
                    slot: *slot,
                    params,
                })
            }
            _ => None,
        }
    }

    fn walk(&mut self, e: &ThfExpr, w: &ThfExpr) -> Result<ThfExpr, ThfDrop> {
        Ok(match e {
            ThfExpr::True | ThfExpr::False => e.clone(),
            ThfExpr::Const(n) => {
                if self.sorts.get(n.as_str()) == Some(&&HoSort::O) {
                    self.holds(e.clone(), w)
                } else {
                    e.clone()
                }
            }
            ThfExpr::Var(v) => {
                if self.binders.get(v) == Some(&HoSort::O) {
                    self.holds(e.clone(), w)
                } else {
                    e.clone()
                }
            }
            ThfExpr::App(..) => {
                let (head, args) = spine(e);
                let ThfExpr::Const(h) = head else {
                    return Err(ThfDrop::ModalUnsupported);
                };
                if let Some(kind) = self.modal_kind(h) {
                    return self.modal(h, kind, &args, w);
                }
                let app = self.application(head, h, &args, w)?;
                if self.is_formula_fn(h) {
                    self.holds(app, w)
                } else {
                    app
                }
            }
            ThfExpr::Not(a) => ThfExpr::Not(Box::new(self.walk_at(self.polarity.flip(), a, w)?)),
            ThfExpr::And(es) => ThfExpr::And(self.walk_all(es, w)?),
            ThfExpr::Or(es) => ThfExpr::Or(self.walk_all(es, w)?),
            ThfExpr::Imp(a, b) => ThfExpr::Imp(
                Box::new(self.walk_at(self.polarity.flip(), a, w)?),
                Box::new(self.walk(b, w)?),
            ),
            ThfExpr::Iff(a, b) => ThfExpr::Iff(
                Box::new(self.walk_at(Polarity::Both, a, w)?),
                Box::new(self.walk_at(Polarity::Both, b, w)?),
            ),
            ThfExpr::Eq(a, b) if self.is_name(a) || self.is_name(b) => {
                ThfExpr::Eq(Box::new(self.name(a, w)?), Box::new(self.name(b, w)?))
            }
            ThfExpr::Eq(a, b) => ThfExpr::Eq(
                Box::new(self.walk_at(Polarity::Both, a, w)?),
                Box::new(self.walk_at(Polarity::Both, b, w)?),
            ),
            ThfExpr::Forall(v, s, b) | ThfExpr::Exists(v, s, b) => {
                let sort = lift_binder(s)?;
                let saved = self.binders.insert(*v, s.clone());
                let body = self.walk(b, w);
                match saved {
                    Some(old) => self.binders.insert(*v, old),
                    None => self.binders.remove(v),
                };
                let body = Box::new(body?);
                if matches!(e, ThfExpr::Forall(..)) {
                    ThfExpr::Forall(*v, sort, body)
                } else {
                    ThfExpr::Exists(*v, sort, body)
                }
            }
            #[cfg(feature = "external-prover")]
            ThfExpr::Lam(..) => return Err(ThfDrop::ModalUnsupported),
        })
    }

    fn walk_all(&mut self, es: &[ThfExpr], w: &ThfExpr) -> Result<Vec<ThfExpr>, ThfDrop> {
        es.iter().map(|x| self.walk(x, w)).collect()
    }

    /// A modal operator occurrence at world `w`.
    fn modal(
        &mut self,
        h: &str,
        kind: ModalKind,
        args: &[&ThfExpr],
        w: &ThfExpr,
    ) -> Result<ThfExpr, ThfDrop> {
        let v = self.fresh();
        let next = ThfExpr::Var(v);
        let (acc_params, formula, op, params, derived) = match kind {
            ModalKind::Attribute => {
                let [formula, modality] = args else {
                    return Err(ThfDrop::ModalUnsupported);
                };
                let modality = self.walk_at(Polarity::Both, modality, w)?;
                let derived = match &modality {
                    ThfExpr::Const(name) => self
                        .vocab
                        .derived(name)
                        .map(|(k, base)| (k, base.to_string())),
                    _ => None,
                };
                let (op, derived) = match derived {
                    Some((kind, base)) => {
                        self.declare(ThfConst {
                            name: base.clone(),
                            sort: HoSort::I,
                        });
                        (ThfExpr::Const(base), Some(kind))
                    }
                    None => (modality, None),
                };
                if let ThfExpr::Const(name) = &op {
                    if self.vocab.neighborhood(name).is_some() {
                        return self.neighborhood(op, Vec::new(), formula, derived, w);
                    }
                }
                (0, *formula, op, Vec::new(), derived)
            }
            ModalKind::Operator { slot, params } => {
                let mut ps = Vec::with_capacity(params);
                for (i, a) in args.iter().enumerate() {
                    if i != slot {
                        ps.push(self.walk_at(Polarity::Both, a, w)?);
                    }
                }
                let name = operator_individual(h);
                self.declare(ThfConst {
                    name: name.clone(),
                    sort: HoSort::I,
                });
                let formula = args.get(slot).ok_or(ThfDrop::ModalUnsupported)?;
                if self.vocab.neighborhood(h).is_some() {
                    return self.neighborhood(ThfExpr::Const(name), ps, formula, None, w);
                }
                (params, *formula, ThfExpr::Const(name), ps, None)
            }
        };
        let acc = accessibility(acc_params).ok_or(ThfDrop::ModalUnsupported)?;
        let acc_name = acc.name.clone();
        self.declare(acc);
        let guarded = !(self.conjecture && self.polarity == Polarity::Pos);
        let guard_atom = if guarded {
            let guard = holds_guard(acc_params);
            let atom = guard_atom(&guard.name, op.clone(), params.clone(), w.clone());
            self.declare(guard);
            Some(atom)
        } else {
            None
        };
        let atom = access_atom(&acc_name, op, params, w.clone(), next.clone());
        let body_polarity = match derived {
            Some(Derived::BoxNot) => self.polarity.flip(),
            _ => self.polarity,
        };
        let body = self.walk_at(body_polarity, formula, &next)?;
        let quantified = match derived {
            Some(Derived::Diamond) => {
                ThfExpr::Exists(v, HoSort::W, Box::new(ThfExpr::And(vec![atom, body])))
            }
            Some(Derived::BoxNot) => ThfExpr::Forall(
                v,
                HoSort::W,
                Box::new(ThfExpr::Imp(
                    Box::new(atom),
                    Box::new(ThfExpr::Not(Box::new(body))),
                )),
            ),
            None => ThfExpr::Forall(
                v,
                HoSort::W,
                Box::new(ThfExpr::Imp(Box::new(atom), Box::new(body))),
            ),
        };
        Ok(match guard_atom {
            Some(g) => ThfExpr::And(vec![g, quantified]),
            None => quantified,
        })
    }

    /// A neighborhood operator occurrence at `w` (`(doubts A F)`, or
    /// `(modalAttribute F M)` for a neighborhood modality M): the
    /// proposition F (the set of worlds where it holds) stands in the
    /// operator to its parameters at `w`,
    ///   ?[P: w > $o]: (![V: w]: (P@V <=> F@V)) & (s__neighborhoodK @ op @ params... @ P @ w).
    /// A derived `[]~M` reads M of the negated proposition, `<>M` its dual.
    /// Lambda-free, since the embedded Vampire takes no lambdas.
    fn neighborhood(
        &mut self,
        op: ThfExpr,
        params: Vec<ThfExpr>,
        formula: &ThfExpr,
        derived: Option<Derived>,
        w: &ThfExpr,
    ) -> Result<ThfExpr, ThfDrop> {
        let nb = neighborhood_relation(params.len()).ok_or(ThfDrop::ModalUnsupported)?;
        let nb_name = nb.name.clone();
        self.declare(nb);
        let (p, names) = self.name_proposition(formula, derived.is_some())?;
        let holds = neighborhood_atom(&nb_name, op, params, ThfExpr::Var(p), w.clone());
        let prop = ThfExpr::Exists(
            p,
            proposition_sort(),
            Box::new(ThfExpr::And(vec![names, holds])),
        );
        Ok(match derived {
            Some(Derived::Diamond) => ThfExpr::Not(Box::new(prop)),
            _ => prop,
        })
    }

    /// A fresh proposition `P` and its definition `![V: w]: P@V <=> F@V`
    /// (`~F` when `negate`): the set of worlds where `formula` holds.
    fn name_proposition(
        &mut self,
        formula: &ThfExpr,
        negate: bool,
    ) -> Result<(u32, ThfExpr), ThfDrop> {
        let p = self.fresh();
        let v = self.fresh();
        let mut body = self.walk_at(Polarity::Both, formula, &ThfExpr::Var(v))?;
        if negate {
            body = ThfExpr::Not(Box::new(body));
        }
        let at_v = ThfExpr::App(Box::new(ThfExpr::Var(p)), Box::new(ThfExpr::Var(v)));
        let names = ThfExpr::Forall(
            v,
            HoSort::W,
            Box::new(ThfExpr::Iff(Box::new(at_v), Box::new(body))),
        );
        Ok((p, names))
    }

    /// `name` true at `w`: `(s__holds @ name @ w)`.
    fn holds(&mut self, name: ThfExpr, w: &ThfExpr) -> ThfExpr {
        self.declare(holds_relation());
        ThfExpr::apply(ThfExpr::Const(HOLDS.to_string()), vec![name, w.clone()])
    }

    /// A function whose values are formulas (range `Formula`, e.g.
    /// `PremisesFn`): its value is a formula name.
    fn is_formula_fn(&self, h: &str) -> bool {
        base_constant(h).ends_with("Fn")
            && self
                .sorts
                .get(h)
                .is_some_and(|s| matches!(s, HoSort::Fn(..)) && s.uncurry().1 == HoSort::O)
    }

    /// The application at `w` of `h`, a relation or function that is not a
    /// modal operator: formula arguments by name, the others walked, and
    /// `w` last unless `h` is rigid.
    fn application(
        &mut self,
        head: &ThfExpr,
        h: &str,
        args: &[&ThfExpr],
        w: &ThfExpr,
    ) -> Result<ThfExpr, ThfDrop> {
        let slots = self.sorts.get(h).map(|s| s.uncurry().0).unwrap_or_default();
        let mut out = Vec::with_capacity(args.len() + 1);
        for (i, a) in args.iter().enumerate() {
            out.push(if slots.get(i) == Some(&HoSort::O) {
                self.name(a, w)?
            } else {
                self.walk_at(Polarity::Both, a, w)?
            });
        }
        if !self.vocab.is_rigid(h) {
            out.push(w.clone());
        }
        Ok(ThfExpr::apply(head.clone(), out))
    }

    /// Whether `e` is a formula name as it stands: a formula variable, a
    /// propositional constant, or a formula-valued function application.
    fn is_name(&self, e: &ThfExpr) -> bool {
        match e {
            ThfExpr::Var(v) => self.binders.get(v) == Some(&HoSort::O),
            ThfExpr::Const(n) => self.sorts.get(n.as_str()) == Some(&&HoSort::O),
            ThfExpr::App(..) => matches!(spine(e).0, ThfExpr::Const(h) if self.is_formula_fn(h)),
            _ => false,
        }
    }

    /// The name of formula `e`, an individual.  SUMO's formula arguments
    /// are hyperintensional: `(increasesLikelihood A B)` relates two
    /// formulas, distinct whenever A and B differ, even if they hold in
    /// exactly the same worlds.  A truth value, or the set of worlds where a
    /// formula holds, would make two such formulas one argument, which
    /// refutes SUMO's irreflexive formula relations.  A formula variable or
    /// propositional constant is a name already, and a formula-valued
    /// function application denotes one; any other formula is named by a
    /// function of its free variables, one per formula up to the names of
    /// its variables, with the definition
    /// `![x..., V: w]: (s__holds @ (name @ x...) @ V) <=> F@V`.
    fn name(&mut self, e: &ThfExpr, w: &ThfExpr) -> Result<ThfExpr, ThfDrop> {
        if self.is_name(e) {
            return match e {
                ThfExpr::App(..) => {
                    let (head, args) = spine(e);
                    let ThfExpr::Const(h) = head else {
                        return Err(ThfDrop::ModalUnsupported);
                    };
                    let h = h.clone();
                    self.application(head, &h, &args, w)
                }
                _ => Ok(e.clone()),
            };
        }
        let mut free = Vec::new();
        free_vars(e, &mut Vec::new(), &mut free);
        let mut sorts = Vec::with_capacity(free.len());
        for v in &free {
            let s = self.binders.get(v).cloned().unwrap_or(HoSort::I);
            sorts.push(lift_binder(&s)?);
        }
        let name = formula_name(e, &free);
        let term = ThfExpr::apply(
            ThfExpr::Const(name.clone()),
            free.iter().map(|v| ThfExpr::Var(*v)).collect(),
        );
        if !self.defs.iter().any(|(n, _)| *n == name) {
            self.declare(ThfConst {
                name: name.clone(),
                sort: HoSort::curry(&sorts, HoSort::I),
            });
            let conjecture = std::mem::replace(&mut self.conjecture, false);
            let v = self.fresh();
            let body = self.walk_at(Polarity::Both, e, &ThfExpr::Var(v));
            self.conjecture = conjecture;
            let truth = self.holds(term.clone(), &ThfExpr::Var(v));
            let mut def = ThfExpr::Forall(
                v,
                HoSort::W,
                Box::new(ThfExpr::Iff(Box::new(truth), Box::new(body?))),
            );
            for (x, s) in free.iter().zip(&sorts).rev() {
                def = ThfExpr::Forall(*x, s.clone(), Box::new(def));
            }
            self.defs.push((name, def));
        }
        Ok(term)
    }

    /// The plain-THF declarations, world-indexed: modal operators vanish
    /// (they no longer occur applied), propositional constants are formula
    /// names, non-rigid relations and functions take a world, and formula
    /// argument slots and formula values are names.
    fn decls(&self, plain: &[ThfConst]) -> Vec<ThfConst> {
        let mut out = Vec::with_capacity(plain.len() + self.added.len());
        for d in plain {
            if self.modal_kind(&d.name).is_some() {
                continue;
            }
            let sort = match &d.sort {
                HoSort::O => HoSort::I,
                s @ HoSort::Fn(..) => {
                    let (args, mut ret) = s.uncurry();
                    let mut args: Vec<HoSort> = args
                        .into_iter()
                        .map(|a| if a == HoSort::O { HoSort::I } else { a })
                        .collect();
                    if !self.vocab.is_rigid(&d.name) {
                        args.push(HoSort::W);
                    }
                    if self.is_formula_fn(&d.name) {
                        ret = HoSort::I;
                    }
                    HoSort::curry(&args, ret)
                }
                s => s.clone(),
            };
            out.push(ThfConst {
                name: d.name.clone(),
                sort,
            });
        }
        out.extend(self.added.iter().cloned());
        out
    }
}

/// The modal sort of a quantified variable: a formula variable ranges over
/// formula names, `$i`.  Predicate variables (`$i > $o`, from `KappaFn`)
/// are not supported.
fn lift_binder(s: &HoSort) -> Result<HoSort, ThfDrop> {
    match s {
        HoSort::O => Ok(HoSort::I),
        HoSort::Fn(..) => Err(ThfDrop::ModalUnsupported),
        s => Ok(s.clone()),
    }
}

/// `(f @ a @ b)` -> `(f, [a, b])`.
fn spine(e: &ThfExpr) -> (&ThfExpr, Vec<&ThfExpr>) {
    let mut args = Vec::new();
    let mut cur = e;
    while let ThfExpr::App(f, a) = cur {
        args.push(&**a);
        cur = f;
    }
    args.reverse();
    (cur, args)
}

/// The variables free in `e` (not bound within it), in order of first
/// occurrence.
fn free_vars(e: &ThfExpr, bound: &mut Vec<u32>, out: &mut Vec<u32>) {
    match e {
        ThfExpr::Var(v) => {
            if !bound.contains(v) && !out.contains(v) {
                out.push(*v);
            }
        }
        ThfExpr::Const(_) | ThfExpr::True | ThfExpr::False => {}
        ThfExpr::App(a, b) | ThfExpr::Imp(a, b) | ThfExpr::Iff(a, b) | ThfExpr::Eq(a, b) => {
            free_vars(a, bound, out);
            free_vars(b, bound, out);
        }
        ThfExpr::Not(a) => free_vars(a, bound, out),
        ThfExpr::And(es) | ThfExpr::Or(es) => es.iter().for_each(|x| free_vars(x, bound, out)),
        ThfExpr::Forall(v, _, b) | ThfExpr::Exists(v, _, b) => {
            bound.push(*v);
            free_vars(b, bound, out);
            bound.pop();
        }
        #[cfg(feature = "external-prover")]
        ThfExpr::Lam(v, _, b) => {
            bound.push(*v);
            free_vars(b, bound, out);
            bound.pop();
        }
    }
}

/// `e` with every variable renumbered by `order` (its position there).
fn renumber(e: &ThfExpr, order: &[u32]) -> ThfExpr {
    let r = |x: &ThfExpr| Box::new(renumber(x, order));
    let v = |x: &u32| order.iter().position(|y| y == x).map_or(*x, |k| k as u32);
    match e {
        ThfExpr::Var(x) => ThfExpr::Var(v(x)),
        ThfExpr::Const(_) | ThfExpr::True | ThfExpr::False => e.clone(),
        ThfExpr::App(a, b) => ThfExpr::App(r(a), r(b)),
        ThfExpr::Imp(a, b) => ThfExpr::Imp(r(a), r(b)),
        ThfExpr::Iff(a, b) => ThfExpr::Iff(r(a), r(b)),
        ThfExpr::Eq(a, b) => ThfExpr::Eq(r(a), r(b)),
        ThfExpr::Not(a) => ThfExpr::Not(r(a)),
        ThfExpr::And(es) => ThfExpr::And(es.iter().map(|x| renumber(x, order)).collect()),
        ThfExpr::Or(es) => ThfExpr::Or(es.iter().map(|x| renumber(x, order)).collect()),
        ThfExpr::Forall(x, s, b) => ThfExpr::Forall(v(x), s.clone(), r(b)),
        ThfExpr::Exists(x, s, b) => ThfExpr::Exists(v(x), s.clone(), r(b)),
        #[cfg(feature = "external-prover")]
        ThfExpr::Lam(x, s, b) => ThfExpr::Lam(v(x), s.clone(), r(b)),
    }
}

/// Every variable of `e`, bound or free, appended to `out` in order of first
/// occurrence.
fn collect_vars(e: &ThfExpr, out: &mut Vec<u32>) {
    match e {
        ThfExpr::Var(v) => {
            if !out.contains(v) {
                out.push(*v);
            }
        }
        ThfExpr::Const(_) | ThfExpr::True | ThfExpr::False => {}
        ThfExpr::App(a, b) | ThfExpr::Imp(a, b) | ThfExpr::Iff(a, b) | ThfExpr::Eq(a, b) => {
            collect_vars(a, out);
            collect_vars(b, out);
        }
        ThfExpr::Not(a) => collect_vars(a, out),
        ThfExpr::And(es) | ThfExpr::Or(es) => es.iter().for_each(|x| collect_vars(x, out)),
        ThfExpr::Forall(v, _, b) | ThfExpr::Exists(v, _, b) => {
            if !out.contains(v) {
                out.push(*v);
            }
            collect_vars(b, out);
        }
        #[cfg(feature = "external-prover")]
        ThfExpr::Lam(v, _, b) => {
            if !out.contains(v) {
                out.push(*v);
            }
            collect_vars(b, out);
        }
    }
}

/// `e` with its variables renumbered in order of first occurrence, as text:
/// equal for alpha-equivalent expressions.
#[cfg(feature = "external-prover")]
fn canonical(e: &ThfExpr) -> String {
    let mut order = Vec::new();
    collect_vars(e, &mut order);
    renumber(e, &order).thf()
}

/// The name constant of formula `e` with free variables `free`: a hash of
/// its plain-THF text with its variables renumbered in order of first
/// occurrence, free ones first, so a formula gets the same name in every
/// sentence.
fn formula_name(e: &ThfExpr, free: &[u32]) -> String {
    let mut order = free.to_vec();
    collect_vars(e, &mut order);
    let canon = renumber(e, &order).thf();
    format!(
        "{FORMULA_NAME_PREFIX}{:016x}",
        crate::types::hash_file_contents(canon.as_bytes())
    )
}

fn max_var(e: &ThfExpr) -> Option<u32> {
    match e {
        ThfExpr::Var(v) => Some(*v),
        ThfExpr::Const(_) | ThfExpr::True | ThfExpr::False => None,
        ThfExpr::App(a, b) | ThfExpr::Imp(a, b) | ThfExpr::Iff(a, b) | ThfExpr::Eq(a, b) => {
            max_var(a).max(max_var(b))
        }
        ThfExpr::Not(a) => max_var(a),
        ThfExpr::And(es) | ThfExpr::Or(es) => es.iter().filter_map(max_var).max(),
        ThfExpr::Forall(v, _, b) | ThfExpr::Exists(v, _, b) => Some(*v).max(max_var(b)),
        #[cfg(feature = "external-prover")]
        ThfExpr::Lam(v, _, b) => Some(*v).max(max_var(b)),
    }
}

/// World-index one plain-THF lowering.
fn modalize(cached: &ThfCached, world: World) -> Result<ThfCached, ThfDrop> {
    if !cached.defs.is_empty() {
        return Err(ThfDrop::ModalUnsupported);
    }
    let mut m = Modalizer::new(cached);
    let expr = match world {
        World::All => {
            let w = m.fresh();
            let body = m.walk(&cached.expr, &ThfExpr::Var(w))?;
            ThfExpr::Forall(w, HoSort::W, Box::new(body))
        }
        World::Actual | World::Conjecture => {
            m.conjecture = matches!(world, World::Conjecture);
            m.declare(ThfConst {
                name: ACTUAL_WORLD.to_string(),
                sort: HoSort::W,
            });
            m.walk(&cached.expr, &ThfExpr::Const(ACTUAL_WORLD.to_string()))?
        }
    };
    Ok(ThfCached {
        expr,
        decls: m.decls(&cached.decls),
        defs: m.defs.into_iter().map(|(_, def)| def).collect(),
    })
}

/// Every `(accrelnK @ op @ ...)` or `(s__neighborhoodK @ op @ ...)` atom
/// with a constant operator in `e`, as `(relation, operator, parameter
/// count)`.
fn modal_uses(e: &ThfExpr, out: &mut BTreeSet<(String, String, usize)>) {
    match e {
        ThfExpr::App(..) => {
            let (head, args) = spine(e);
            if let (ThfExpr::Const(h), Some(ThfExpr::Const(op))) = (head, args.first()) {
                let k = h
                    .strip_prefix("s__accreln")
                    .or_else(|| h.strip_prefix(NEIGHBORHOOD))
                    .and_then(|k| k.parse::<usize>().ok());
                if let Some(k) = k {
                    out.insert((h.clone(), op.clone(), k - 1));
                }
            }
            for a in args {
                modal_uses(a, out);
            }
        }
        ThfExpr::Not(a) => modal_uses(a, out),
        ThfExpr::Imp(a, b) | ThfExpr::Iff(a, b) | ThfExpr::Eq(a, b) => {
            modal_uses(a, out);
            modal_uses(b, out);
        }
        ThfExpr::And(es) | ThfExpr::Or(es) => es.iter().for_each(|x| modal_uses(x, out)),
        ThfExpr::Forall(_, _, b) | ThfExpr::Exists(_, _, b) => modal_uses(b, out),
        #[cfg(feature = "external-prover")]
        ThfExpr::Lam(_, _, b) => modal_uses(b, out),
        ThfExpr::Var(_) | ThfExpr::Const(_) | ThfExpr::True | ThfExpr::False => {}
    }
}

impl TranslationLayer {
    /// Lower a root sentence for the `formulas_modal` cache: its plain-THF
    /// lowering, world-indexed and true in every world.
    pub(crate) fn lower_root_modal(&self, sid: SentenceId) -> ThfEntry {
        match self.formulas_thf.get(self, sid) {
            ThfEntry::Formula(c) => match modalize(&c, World::All) {
                Ok(m) => ThfEntry::Formula(m),
                Err(d) => ThfEntry::Dropped(d),
            },
            dropped => dropped,
        }
    }

    /// A hypothesis that is a fact (no free variables): its plain-THF
    /// lowering, world-indexed at the actual world.  Not cached: hypotheses
    /// are per query.
    #[cfg(feature = "external-prover")]
    fn lower_fact_modal(&self, sid: SentenceId) -> ThfEntry {
        match self.formulas_thf.get(self, sid) {
            ThfEntry::Formula(c) => match modalize(&c, World::Actual) {
                Ok(m) => ThfEntry::Formula(m),
                Err(d) => ThfEntry::Dropped(d),
            },
            dropped => dropped,
        }
    }

    /// Assemble a modal THF problem: the THF sibling's selection and
    /// conjecture, world-indexed (see the module docs), plus the world sort,
    /// the accessibility relations, and the frame axioms of every operator
    /// and modality the problem uses.
    #[cfg(feature = "external-prover")]
    pub(crate) fn assemble_problem_modal(
        &self,
        axiom_sids: &[SentenceId],
        seed_sids: &[SentenceId],
        conjecture: &[SentenceId],
        query_scope: Option<Scope>,
    ) -> (HoProblem, Vec<SentenceId>) {
        let sids = self.prepare_problem_sids(axiom_sids, seed_sids, conjecture, query_scope);
        let hypotheses: HashSet<SentenceId> = seed_sids.iter().copied().collect();
        let mut problem = HoProblem::new();
        problem.declare_type(WORLD_SORT);
        let mut sid_map: Vec<SentenceId> = Vec::new();
        let mut dropped = 0usize;
        // Formula-name definitions, once each however many sentences name
        // the formula.
        let mut defined: HashSet<String> = HashSet::new();
        let mut define = |problem: &mut HoProblem, defs: Vec<ThfExpr>| {
            for def in defs {
                if defined.insert(canonical(&def)) {
                    problem.with_axiom(def);
                }
            }
        };
        for &sid in &sids {
            let entry = if hypotheses.contains(&sid) && self.root_vars(sid).1.is_empty() {
                self.lower_fact_modal(sid)
            } else {
                self.formula_modal(sid)
            };
            match entry {
                ThfEntry::Formula(cf) => {
                    for d in cf.decls {
                        problem.declare(d);
                    }
                    problem.with_axiom(cf.expr);
                    define(&mut problem, cf.defs);
                    sid_map.push(sid);
                }
                ThfEntry::Dropped(reason) => {
                    dropped += 1;
                    crate::log!(
                        Debug,
                        "sigmakee_rs_core::trans",
                        format!("modal thf: dropped sid {sid}: {reason:?}")
                    );
                }
            }
        }
        if dropped > 0 {
            crate::log!(
                Debug,
                "sigmakee_rs_core::trans",
                format!(
                    "modal thf: {dropped} of {} selected sentences dropped",
                    sids.len()
                )
            );
        }

        if let Some(cf) = self.lower_conjecture_thf(conjecture, query_scope) {
            match modalize(&cf, World::Conjecture) {
                Ok(m) => {
                    for d in m.decls {
                        problem.declare(d);
                    }
                    problem.conjecture(m.expr);
                    define(&mut problem, m.defs);
                }
                Err(reason) => {
                    crate::log!(
                        Debug,
                        "sigmakee_rs_core::trans",
                        format!("modal thf: conjecture dropped: {reason:?}")
                    );
                }
            }
        }

        let mut uses = BTreeSet::new();
        for ax in problem.axioms() {
            modal_uses(ax, &mut uses);
        }
        if let Some(c) = problem.conjecture_ref() {
            modal_uses(c, &mut uses);
        }
        let vocab = ModalVocab::get();
        for (acc, op, params) in uses {
            if let Some(axioms) = vocab.neighborhood(&op) {
                for &ax in axioms {
                    problem.with_axiom(neighborhood_axiom(&acc, &op, params, ax));
                }
                continue;
            }
            let named = op.strip_suffix(M).unwrap_or(&op);
            for &ax in vocab.system(named).frame_axioms() {
                problem.with_axiom(frame_axiom(&acc, &op, params, ax));
            }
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
        (subclass BinaryPredicate Predicate) (subclass TernaryPredicate Predicate)
        (subclass Predicate Relation) (subclass UnaryFunction Function) (subclass Function Relation)
        (subclass Formula Sentence)
        (instance knows BinaryPredicate) (domain knows 1 CognitiveAgent) (domain knows 2 Formula)
        (instance believes BinaryPredicate) (domain believes 1 CognitiveAgent) (domain believes 2 Formula)
        (instance doubts BinaryPredicate) (domain doubts 1 CognitiveAgent) (domain doubts 2 Formula)
        (instance holdsDuring BinaryPredicate) (domain holdsDuring 1 TimePosition) (domain holdsDuring 2 Formula)
        (instance describes BinaryPredicate) (domain describes 1 Formula) (domain describes 2 Entity)
        (instance modalAttribute BinaryPredicate) (domain modalAttribute 1 Formula) (domain modalAttribute 2 NormativeAttribute)
        (instance deprivesNorm TernaryPredicate) (domain deprivesNorm 1 CognitiveAgent) (domain deprivesNorm 2 NormativeAttribute) (domain deprivesNorm 3 Formula)
        (instance entails BinaryPredicate) (domain entails 1 Formula) (domain entails 2 Formula)
        (instance acquaintance BinaryPredicate) (domain acquaintance 1 Human) (domain acquaintance 2 Human)
        (instance located BinaryPredicate) (domain located 1 Physical) (domain located 2 Object)
        (instance YearFn UnaryFunction) (domain YearFn 1 Integer) (range YearFn TimeInterval)
        (subclass Human CognitiveAgent)
    ";

    fn make_trans(extra: &str) -> TranslationLayer {
        let mut syn = SyntacticLayer::default();
        syn.load_kif(&format!("{SIGNATURES}\n{extra}"), "t");
        TranslationLayer::new(SemanticLayer::new(syn))
    }

    /// The root sentence mentioning the symbol `marker` (unique to the test
    /// sentence, absent from the signatures).
    fn root_with(t: &TranslationLayer, marker: &str) -> SentenceId {
        let syn = &t.semantic.syntactic;
        let id = syn.sym_id(marker).expect("marker symbol");
        syn.root_sids()
            .into_iter()
            .find(|&sid| syn.sentence_symbols(sid).contains(&id))
            .unwrap_or_else(|| panic!("no root mentions {marker}"))
    }

    fn modal_of(t: &TranslationLayer, marker: &str) -> ThfCached {
        match t.lower_root_modal(root_with(t, marker)) {
            ThfEntry::Formula(c) => c,
            ThfEntry::Dropped(d) => panic!("dropped: {d:?}"),
        }
    }

    /// The distinct world variables bound in `text`.
    fn world_binders(text: &str) -> HashSet<String> {
        text.match_indices(": w]")
            .map(|(i, _)| {
                let start = text[..i].rfind('X').unwrap_or(i);
                text[start..i].to_string()
            })
            .collect()
    }

    fn count(text: &str, pat: &str) -> usize {
        text.matches(pat).count()
    }

    #[test]
    fn nested_operators_chain_through_fresh_worlds() {
        let t = make_trans(
            "(holdsDuring (YearFn 2025) (knows John (believes Sue (acquaintance Bill Jane))))",
        );
        let c = modal_of(&t, "Jane");
        let text = c.expr.thf();
        assert_eq!(
            count(
                &text,
                "s__accreln2 @ s__holdsDuring__m @ (s__YearFn @ n__2025)"
            ),
            1,
            "{text}"
        );
        assert_eq!(
            count(&text, "s__accreln2 @ s__knows__m @ s__John"),
            1,
            "{text}"
        );
        assert_eq!(
            count(&text, "s__accreln2 @ s__believes__m @ s__Sue"),
            1,
            "{text}"
        );
        // Three accessibility steps, four distinct worlds, and the innermost
        // atom evaluated at the last one.
        assert_eq!(world_binders(&text).len(), 4, "{text}");
        assert!(
            text.contains("(s__acquaintance @ s__Bill @ s__Jane @ X3)"),
            "{text}"
        );
        // Each occurrence is guarded: knowing a tautology is not automatic.
        assert!(
            text.contains("(s__modalHolds2 @ s__knows__m @ s__John @ X1)"),
            "{text}"
        );
        // YearFn is rigid: no world argument.
        assert!(!text.contains("s__YearFn @ n__2025 @"), "{text}");
        let sorts: HashMap<_, _> = c
            .decls
            .iter()
            .map(|d| (d.name.as_str(), d.sort.thf()))
            .collect();
        assert_eq!(sorts["s__acquaintance"], "$i > $i > w > $o");
        assert_eq!(sorts["s__YearFn"], "$i > $i");
        assert_eq!(sorts["s__accreln2"], "$i > $i > w > w > $o");
        assert!(
            !sorts.contains_key("s__knows"),
            "operators vanish: {sorts:?}"
        );
    }

    #[test]
    fn sibling_modals_get_distinct_worlds() {
        let t = make_trans(
            "(<=> (modalAttribute ?F Prohibition) (not (modalAttribute ?F Permission)))",
        );
        let c = modal_of(&t, "Prohibition");
        let text = c.expr.thf();
        assert!(
            text.contains("[X0: $i]") && text.contains("(s__holds @ X0 @ X"),
            "formula variable ranges over names, true through s__holds: {text}"
        );
        assert_eq!(
            world_binders(&text).len(),
            3,
            "axiom world + one per modal: {text}"
        );
        // Standard deontic logic: both over Obligation's relation; Prohibition
        // the box of the negation, Permission the diamond.
        assert!(!text.contains("s__accreln1 @ s__Prohibition"), "{text}");
        assert!(!text.contains("s__accreln1 @ s__Permission"), "{text}");
        assert!(
            text.contains("=> (~ (s__holds @ X0 @ X"),
            "box of the negation: {text}"
        );
        assert!(text.contains("(? [X"), "Permission is a diamond: {text}");
        assert_eq!(count(&text, "s__accreln1 @ s__Obligation @"), 2, "{text}");
    }

    #[test]
    fn three_place_norm_operator_and_its_parameters() {
        let t = make_trans(
            "(=> (located ?AGENT Home1) (deprivesNorm ?AGENT Permission (located ?AGENT Home1)))",
        );
        let text = modal_of(&t, "Home1").expr.thf();
        assert!(
            text.contains("s__accreln3 @ s__deprivesNorm__m @ X0 @ s__Permission @"),
            "{text}"
        );
    }

    #[test]
    fn formula_argument_found_by_domain_not_position() {
        // describes takes its formula FIRST.
        let t = make_trans("(describes (located Rex Yard) Report1)");
        let text = modal_of(&t, "Report1").expr.thf();
        assert!(
            text.contains("s__accreln2 @ s__describes__m @ s__Report1 @"),
            "{text}"
        );
        assert!(
            text.contains("(s__located @ s__Rex @ s__Yard @ X1)"),
            "{text}"
        );
    }

    /// The name constants in `text`, in order of first occurrence.
    fn names_in(text: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (i, _) in text.match_indices(FORMULA_NAME_PREFIX) {
            let end = text[i..]
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .map_or(text.len(), |e| i + e);
            let n = text[i..end].to_string();
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }

    #[test]
    fn non_modal_formula_predicates_relate_formula_names() {
        let t = make_trans("(entails (located Rex Yard) (located Rex Earth))");
        let c = modal_of(&t, "Earth");
        let text = c.expr.thf();
        assert!(!text.contains("accreln"), "{text}");
        let names = names_in(&text);
        assert_eq!(names.len(), 2, "{text}");
        assert_eq!(
            text,
            format!(
                "(! [X0: w] : (s__entails @ {} @ {} @ X0))",
                names[0], names[1]
            )
        );
        let sorts: HashMap<_, _> = c
            .decls
            .iter()
            .map(|d| (d.name.as_str(), d.sort.thf()))
            .collect();
        assert_eq!(sorts["s__entails"], "$i > $i > w > $o");
        assert_eq!(sorts[names[0].as_str()], "$i");
        assert_eq!(sorts["s__holds"], "$i > w > $o");
        let defs: Vec<String> = c.defs.iter().map(|d| d.thf()).collect();
        assert_eq!(defs.len(), 2, "{defs:?}");
        assert!(
            defs[0].contains(&format!(
                "((s__holds @ {} @ X1) <=> (s__located @ s__Rex @ s__Yard @ X1))",
                names[0]
            )),
            "{defs:?}"
        );
    }

    #[test]
    fn formula_names_are_hyperintensional() {
        let t = make_trans(
            "(instance likelier BinaryPredicate)\n\
             (domain likelier 1 Formula)\n\
             (domain likelier 2 Formula)\n\
             (likelier (and (located Rex Yard) (located Rex Earth)) \
                       (and (located Rex Earth) (located Rex Yard)))",
        );
        let c = modal_of(&t, "Earth");
        let names = names_in(&c.expr.thf());
        assert_eq!(
            names.len(),
            2,
            "equivalent formulas keep distinct names: {names:?}"
        );
    }

    #[test]
    fn formula_name_is_independent_of_variable_numbering() {
        let f = |x: u32, y: u32| {
            ThfExpr::apply(
                ThfExpr::Const("s__located".into()),
                vec![ThfExpr::Var(x), ThfExpr::Var(y)],
            )
        };
        assert_eq!(
            formula_name(&f(0, 1), &[0, 1]),
            formula_name(&f(7, 3), &[7, 3])
        );
        assert_ne!(
            formula_name(&f(0, 1), &[0, 1]),
            formula_name(&f(1, 0), &[0, 1])
        );
    }

    #[test]
    fn formula_name_takes_the_free_variables() {
        let t = make_trans(
            "(instance likelier BinaryPredicate)\n\
             (domain likelier 1 Formula)\n\
             (domain likelier 2 Formula)\n\
             (=> (located ?X Earth) (likelier (located ?X Yard) (located Rex Yard)))",
        );
        let c = modal_of(&t, "Earth");
        let text = c.expr.thf();
        let names = names_in(&text);
        assert!(
            text.contains(&format!(
                "(s__likelier @ ({} @ X0) @ {} @",
                names[0], names[1]
            )),
            "{text}"
        );
        let sorts: HashMap<_, _> = c
            .decls
            .iter()
            .map(|d| (d.name.as_str(), d.sort.thf()))
            .collect();
        assert_eq!(sorts[names[0].as_str()], "$i > $i");
        let def = c.defs[0].thf();
        assert!(def.starts_with("(! [X0: $i] : (! ["), "{def}");
    }

    #[test]
    fn formula_variable_argument_is_passed_as_its_name() {
        let t = make_trans(
            "(instance increasesLikelihood BinaryPredicate)\n\
             (domain increasesLikelihood 1 Formula)\n\
             (domain increasesLikelihood 2 Formula)\n\
             (=> (and (increasesLikelihood ?F ?G) (attribute Rex Brave)) \
                 (not (increasesLikelihood ?G ?F)))",
        );
        let c = modal_of(&t, "Brave");
        let text = c.expr.thf();
        assert!(
            text.contains("(s__increasesLikelihood @ X0 @ X1 @ X2)"),
            "{text}"
        );
        assert!(
            text.contains("(s__increasesLikelihood @ X1 @ X0 @ X2)"),
            "{text}"
        );
        assert!(text.contains("[X0: $i]"), "{text}");
        assert!(c.defs.is_empty(), "variables need no definition");
    }

    #[test]
    fn formula_argument_of_a_function_is_named() {
        let t = make_trans(
            "(instance ProbabilityFn UnaryFunction)\n\
             (domain ProbabilityFn 1 Formula)\n\
             (range ProbabilityFn RealNumber)\n\
             (equal (ProbabilityFn (located Rex Yard)) Chance)",
        );
        let c = modal_of(&t, "Chance");
        let text = c.expr.thf();
        let names = names_in(&text);
        assert_eq!(
            text,
            format!(
                "(! [X0: w] : ((s__ProbabilityFn @ {} @ X0) = s__Chance))",
                names[0]
            )
        );
        assert_eq!(c.defs.len(), 1);
    }

    #[test]
    fn possibility_is_the_diamond_of_necessity() {
        let t = make_trans("(modalAttribute (located Rex Yard) Possibility)");
        let text = modal_of(&t, "Possibility").expr.thf();
        assert!(
            text.contains("(? [X1: w] : ((s__accreln1 @ s__Necessity @ X0 @ X1) & (s__located"),
            "{text}"
        );
    }

    #[test]
    fn likely_is_a_neighborhood_of_the_proposition() {
        let t = make_trans("(modalAttribute (located Rex Yard) Likely)");
        let m = modal_of(&t, "Likely");
        let text = m.expr.thf();
        assert!(
            text.contains(
                "(? [X2: w > $o] : ((! [X3: w] : ((X2 @ X3) <=> (s__located @ s__Rex @ s__Yard @ X3))) \
                 & (s__neighborhood1 @ s__Likely @ X2 @ X0)))"
            ),
            "{text}"
        );
        assert!(!text.contains("accreln"), "{text}");
        assert!(!text.contains("modalHolds"), "{text}");
        assert!(m.decls.iter().any(|d| d.name == "s__neighborhood1"));
    }

    #[test]
    fn unlikely_is_likely_of_the_negation() {
        let t = make_trans("(modalAttribute (located Rex Yard) Unlikely)");
        let text = modal_of(&t, "Unlikely").expr.thf();
        assert!(
            text.contains("<=> (~ (s__located @ s__Rex @ s__Yard @ X3)))) & (s__neighborhood1 @ s__Likely @ X2 @ X0)"),
            "{text}"
        );
        assert!(!text.contains("s__Unlikely"), "{text}");
    }

    #[test]
    fn doubts_relates_the_agent_to_a_proposition() {
        let t = make_trans("(doubts Bill (located Rex Yard))");
        let m = modal_of(&t, "Bill");
        let text = m.expr.thf();
        assert!(
            text.contains(
                "((! [X3: w] : ((X2 @ X3) <=> (s__located @ s__Rex @ s__Yard @ X3))) \
                 & (s__neighborhood2 @ s__doubts__m @ s__Bill @ X2 @ X0))"
            ),
            "{text}"
        );
        assert!(!text.contains("accreln"), "{text}");
        assert!(!text.contains("modalHolds"), "{text}");
        let mut uses = BTreeSet::new();
        modal_uses(&m.expr, &mut uses);
        assert_eq!(
            uses.into_iter().collect::<Vec<_>>(),
            vec![(
                "s__neighborhood2".to_string(),
                "s__doubts__m".to_string(),
                1
            )]
        );
    }

    #[test]
    fn neighborhood_uses_are_collected() {
        let t = make_trans("(modalAttribute (located Rex Yard) Unlikely)");
        let mut uses = BTreeSet::new();
        modal_uses(&modal_of(&t, "Unlikely").expr, &mut uses);
        assert_eq!(
            uses.into_iter().collect::<Vec<_>>(),
            vec![("s__neighborhood1".to_string(), "s__Likely".to_string(), 0)]
        );
    }

    #[test]
    fn propositional_constants_are_formula_names() {
        let t = make_trans("(modalAttribute Form1 Obligation)");
        let c = modal_of(&t, "Form1");
        assert!(
            c.expr.thf().contains("(s__holds @ s__Form1__o @ X1)"),
            "{}",
            c.expr.thf()
        );
        let form = c.decls.iter().find(|d| d.name == "s__Form1__o").unwrap();
        assert_eq!(form.sort.thf(), "$i");
    }

    #[test]
    fn kappa_lambdas_are_reported_unsupported() {
        let t = make_trans(
            "(instance KappaFn BinaryFunction) (domain KappaFn 1 SymbolicString) (domain KappaFn 2 Formula) (range KappaFn Class)
             (instance Rex (KappaFn ?X (located ?X Yard)))",
        );
        assert!(matches!(
            t.lower_root_modal(root_with(&t, "Rex")),
            ThfEntry::Dropped(ThfDrop::ModalUnsupported)
        ));
    }

    /// The plain-THF lowering of the root mentioning `marker`, world-indexed
    /// as the conjecture.
    fn conjecture_of(t: &TranslationLayer, marker: &str) -> String {
        match t.formulas_thf.get(t, root_with(t, marker)) {
            ThfEntry::Formula(c) => modalize(&c, World::Conjecture)
                .expect("modalized")
                .expr
                .thf(),
            ThfEntry::Dropped(d) => panic!("dropped: {d:?}"),
        }
    }

    #[test]
    fn positive_conjecture_occurrences_are_unguarded() {
        let t = make_trans("(modalAttribute (equal Hesperus Phosphorus) Necessity)");
        let text = conjecture_of(&t, "Hesperus");
        assert!(!text.contains("modalHolds"), "{text}");
        assert!(
            text.contains("s__accreln1 @ s__Necessity @ s__CW"),
            "{text}"
        );
        // As an axiom or fact the same statement keeps its guard.
        let axiom = modal_of(&t, "Hesperus").expr.thf();
        assert!(axiom.contains("s__modalHolds1 @ s__Necessity"), "{axiom}");
    }

    #[test]
    fn negative_conjecture_occurrences_keep_the_guard() {
        let t =
            make_trans("(=> (knows John (located Rex Yard)) (believes Sue (located Rex Yard)))");
        let text = conjecture_of(&t, "Sue");
        assert!(
            text.contains("s__modalHolds2 @ s__knows__m @ s__John @ s__CW"),
            "antecedent guarded: {text}"
        );
        assert!(!text.contains("s__modalHolds2 @ s__believes__m"), "{text}");
    }
}
