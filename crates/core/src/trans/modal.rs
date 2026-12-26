// crates/core/src/trans/modal.rs
//
// The vocabulary of the modal (Kripke) THF translation (`lower_modal.rs`):
// which SUMO relations are modal operators, which modal system (frame
// axioms) each operator or modality gets, which `modalAttribute`
// modalities are defined over another one's relation (Possibility,
// Permission, Prohibition, Unlikely), which modalities have neighborhood
// semantics instead of a relation (Likely), and which relations are rigid
// (take no world).
// All of it comes from `.cargo/config.toml` through `semantics::consts`.
//
// Accessibility relations, by the number of non-formula arguments an
// operator takes (the operator itself is an individual, so a modality given
// by a variable -- `(modalAttribute ?F ?M)` -- needs no special sort):
//   s__accreln1 : $i > w > w > $o              modalAttribute's modality
//   s__accreln2 : $i > $i > w > w > $o         (knows A F), (holdsDuring T F)
//   s__accreln3 : $i > $i > $i > w > w > $o    (confersNorm A N F)
//
// A neighborhood operator or modality is a predicate on propositions instead:
//   s__neighborhood1 : $i > (w > $o) > w > $o        (modalAttribute F Likely)
//   s__neighborhood2 : $i > $i > (w > $o) > w > $o   (doubts A F)

// Problem assembly (frame and neighborhood axioms, facts at the actual
// world) exists only with the external provers.
#![cfg_attr(not(feature = "external-prover"), allow(dead_code))]

use std::collections::{HashMap, HashSet};

use once_cell::sync::Lazy;

use crate::semantics::consts::{
    HIGHER_ORDER_CATEGORIES, MODAL_DERIVED, MODAL_NEIGHBORHOOD, MODAL_RIGID_RELATIONS,
    MODAL_SYSTEMS,
};
use crate::trans::ir::{HoSort, ThfConst, ThfExpr};
use crate::trans::symbol::{tptp_name, M, S};

/// SUMO's modal-attribute predicate, `(modalAttribute FORMULA MODALITY)`.
pub(crate) const MODAL_ATTRIBUTE: &str = "modalAttribute";

/// The constant for the actual world, at which a conjecture is evaluated.
pub(crate) const ACTUAL_WORLD: &str = "s__CW";

/// A frame condition on an accessibility relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameAx {
    Reflexive,
    Symmetric,
    Transitive,
    Serial,
    Euclidean,
}

/// A normal modal system, as the frame conditions it imposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModalSystem {
    K,
    D,
    T,
    B,
    S4,
    S5,
    D4,
    D45,
}

impl ModalSystem {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "K" => Self::K,
            "D" => Self::D,
            "T" => Self::T,
            "B" => Self::B,
            "S4" => Self::S4,
            "S5" => Self::S5,
            "D4" => Self::D4,
            "D45" => Self::D45,
            _ => return None,
        })
    }

    /// The frame conditions of the system.
    pub(crate) fn frame_axioms(self) -> &'static [FrameAx] {
        use FrameAx::*;
        match self {
            Self::K => &[],
            Self::D => &[Serial],
            Self::T => &[Reflexive],
            Self::B => &[Reflexive, Symmetric],
            Self::S4 => &[Reflexive, Transitive],
            Self::S5 => &[Reflexive, Euclidean],
            Self::D4 => &[Transitive, Serial],
            Self::D45 => &[Euclidean, Transitive, Serial],
        }
    }
}

/// How a derived modality reads over its base modality's relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Derived {
    /// `<>BASE`: true in some accessible world.
    Diamond,
    /// `[]~BASE`: the formula is false in every accessible world.
    BoxNot,
}

/// An axiom on a neighborhood modality N, over propositions P, Q at world W.
/// Aggregation (N P and N Q imply N (P & Q)) is deliberately not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NeighborhoodAx {
    /// `D`: N P implies not N (not P).
    Consistent,
    /// `M`: N P and P entails Q imply N Q.
    Monotone,
    /// `N`: N holds of the necessary proposition.
    Necessitation,
}

impl NeighborhoodAx {
    fn parse(letter: char) -> Option<Self> {
        Some(match letter {
            'D' => Self::Consistent,
            'M' => Self::Monotone,
            'N' => Self::Necessitation,
            _ => return None,
        })
    }
}

/// The configured modal vocabulary, keyed by TPTP constant name (`s__knows`).
pub(crate) struct ModalVocab {
    /// Relations that act as modal operators when they have exactly one
    /// formula argument.
    operators: HashSet<String>,
    /// Operator or modality -> its modal system (absent: K).
    systems: HashMap<String, ModalSystem>,
    /// Derived modality -> how it reads, and the base modality whose relation
    /// it quantifies over.
    derived: HashMap<String, (Derived, String)>,
    /// Neighborhood operator or modality -> its axioms.
    neighborhood: HashMap<String, Vec<NeighborhoodAx>>,
    /// Relations and functions that take no world argument.
    rigid: HashSet<String>,
}

fn sumo_list(csv: &str) -> impl Iterator<Item = &str> {
    csv.split(',').map(str::trim).filter(|s| !s.is_empty())
}

fn constant_of(sumo_name: &str) -> String {
    format!("{S}{}", tptp_name(sumo_name))
}

impl ModalVocab {
    fn from_config() -> Self {
        let operators = HIGHER_ORDER_CATEGORIES
            .iter()
            .flat_map(|(_, csv)| sumo_list(csv))
            .map(constant_of)
            .collect();
        let mut systems = HashMap::new();
        for (system, csv) in MODAL_SYSTEMS {
            if let Some(sys) = ModalSystem::parse(system) {
                for name in sumo_list(csv) {
                    systems.insert(constant_of(name), sys);
                }
            }
        }
        let derived = sumo_list(MODAL_DERIVED)
            .filter_map(|entry| {
                let (name, def) = entry.split_once(':')?;
                let (kind, base) = if let Some(b) = def.trim().strip_prefix("<>") {
                    (Derived::Diamond, b)
                } else {
                    (Derived::BoxNot, def.trim().strip_prefix("[]~")?)
                };
                Some((constant_of(name.trim()), (kind, constant_of(base.trim()))))
            })
            .collect();
        let neighborhood = sumo_list(MODAL_NEIGHBORHOOD)
            .map(|entry| {
                let (name, axioms) = entry.split_once(':').unwrap_or((entry, ""));
                let axioms = axioms.trim().chars().filter_map(NeighborhoodAx::parse);
                (constant_of(name.trim()), axioms.collect())
            })
            .collect();
        let rigid = sumo_list(MODAL_RIGID_RELATIONS).map(constant_of).collect();
        Self {
            operators,
            systems,
            derived,
            neighborhood,
            rigid,
        }
    }

    /// The vocabulary built from `.cargo/config.toml`.
    pub(crate) fn get() -> &'static ModalVocab {
        static VOCAB: Lazy<ModalVocab> = Lazy::new(ModalVocab::from_config);
        &VOCAB
    }

    /// Whether `name` (a TPTP relation constant, possibly with a variable-arity
    /// `__<n>` suffix) is a configured modal operator.
    pub(crate) fn is_operator(&self, name: &str) -> bool {
        self.operators.contains(base_constant(name))
    }

    /// Whether `name` takes no world argument: a configured rigid relation,
    /// or an interpreted TPTP symbol (`$sum`, `$less`, `$to_real`, ...),
    /// whose meaning is the same in every world.
    pub(crate) fn is_rigid(&self, name: &str) -> bool {
        name.starts_with('$') || self.rigid.contains(base_constant(name))
    }

    /// The modal system of an operator or modality constant (default K).
    pub(crate) fn system(&self, name: &str) -> ModalSystem {
        self.systems
            .get(base_constant(name))
            .copied()
            .unwrap_or(ModalSystem::K)
    }

    /// For a derived modality constant, how it reads and its base modality.
    pub(crate) fn derived(&self, name: &str) -> Option<(Derived, &str)> {
        self.derived.get(name).map(|(k, b)| (*k, b.as_str()))
    }

    /// For a neighborhood operator or modality constant (or an operator's
    /// mention individual, `s__doubts__m`), its axioms.
    pub(crate) fn neighborhood(&self, name: &str) -> Option<&[NeighborhoodAx]> {
        let name = name.strip_suffix(M).unwrap_or(name);
        self.neighborhood
            .get(base_constant(name))
            .map(Vec::as_slice)
    }
}

/// `s__partition__7` -> `s__partition`, `s__YearFn__1InFn` -> `s__YearFn`:
/// strips a THF-arithmetic sort suffix (`tff_sort_suffix`), then a
/// variable-arity suffix.
pub(crate) fn base_constant(name: &str) -> &str {
    let name = match name.rsplit_once("__") {
        Some((base, suffix)) if is_sort_suffix(suffix) => base,
        _ => name,
    };
    match name.rsplit_once("__") {
        Some((base, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => name,
    }
}

/// `1InFn`, `0Re2InPred`: one or more `<position><In|Ra|Re>` codes and a
/// `Fn` / `Pred` tail.
fn is_sort_suffix(s: &str) -> bool {
    let Some(mut rest) = s.strip_suffix("Fn").or_else(|| s.strip_suffix("Pred")) else {
        return false;
    };
    let mut codes = 0;
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return false;
        }
        let Some(after) = ["In", "Ra", "Re"]
            .iter()
            .find_map(|c| rest[digits..].strip_prefix(c))
        else {
            return false;
        };
        rest = after;
        codes += 1;
    }
    codes > 0
}

/// The individual that names a modal operator inside an accessibility
/// atom: the operator's relation-mention constant (`s__knows__m`).
pub(crate) fn operator_individual(name: &str) -> String {
    format!("{}{M}", base_constant(name))
}

/// The accessibility relation for an operator with `params` non-formula
/// arguments (0 for `modalAttribute`'s modality), with its declaration.
pub(crate) fn accessibility(params: usize) -> Option<ThfConst> {
    if params > 2 {
        return None;
    }
    let mut args = vec![HoSort::I; params + 1];
    args.extend([HoSort::W, HoSort::W]);
    Some(ThfConst {
        name: format!("s__accreln{}", params + 1),
        sort: HoSort::curry(&args, HoSort::O),
    })
}

/// The guard predicate for an operator with `params` non-formula arguments:
/// `(s__modalHoldsK @ op @ params... @ w)` -- the modal statement holds of
/// these arguments at w -- conjoined with its box, so that a modal statement
/// about a tautology is not automatically true of every argument.
pub(crate) fn holds_guard(params: usize) -> ThfConst {
    let mut args = vec![HoSort::I; params + 1];
    args.push(HoSort::W);
    ThfConst {
        name: format!("s__modalHolds{}", params + 1),
        sort: HoSort::curry(&args, HoSort::O),
    }
}

/// The name prefix of the neighborhood predicates.
pub(crate) const NEIGHBORHOOD: &str = "s__neighborhood";

/// The neighborhood predicate for an operator with `params` non-formula
/// arguments (0 for `modalAttribute`'s modality): `(N @ op @ params... @ P @
/// w)` -- proposition P stands in op to the parameters at w.
pub(crate) fn neighborhood_relation(params: usize) -> Option<ThfConst> {
    if params > 2 {
        return None;
    }
    let mut args = vec![HoSort::I; params + 1];
    args.extend([proposition_sort(), HoSort::W]);
    Some(ThfConst {
        name: format!("{NEIGHBORHOOD}{}", params + 1),
        sort: HoSort::curry(&args, HoSort::O),
    })
}

/// A proposition: a set of worlds, `w > $o`.
pub(crate) fn proposition_sort() -> HoSort {
    HoSort::Fn(Box::new(HoSort::W), Box::new(HoSort::O))
}

/// `(N @ op @ params... @ prop @ at)`.
pub(crate) fn neighborhood_atom(
    nb: &str,
    op: ThfExpr,
    params: Vec<ThfExpr>,
    prop: ThfExpr,
    at: ThfExpr,
) -> ThfExpr {
    let mut args = vec![op];
    args.extend(params);
    args.push(prop);
    args.push(at);
    ThfExpr::apply(ThfExpr::Const(nb.to_string()), args)
}

/// One neighborhood axiom for operator `op` over the relation `nb`,
/// universally closed over the operator's `params` extra arguments, as a
/// lambda-free formula (the embedded Vampire takes no lambdas).
pub(crate) fn neighborhood_axiom(nb: &str, op: &str, params: usize, ax: NeighborhoodAx) -> ThfExpr {
    let (p, q, w, v) = (0, 1, 2, 3);
    let ps: Vec<u32> = (4..4 + params as u32).collect();
    let var = ThfExpr::Var;
    let at = |prop: u32| ThfExpr::App(Box::new(var(prop)), Box::new(var(v)));
    let holds = |prop: u32| {
        neighborhood_atom(
            nb,
            ThfExpr::Const(op.to_string()),
            ps.iter().map(|&x| var(x)).collect(),
            var(prop),
            var(w),
        )
    };
    let every_world = |body: ThfExpr| ThfExpr::Forall(v, HoSort::W, Box::new(body));
    let imp = |a: ThfExpr, b: ThfExpr| ThfExpr::Imp(Box::new(a), Box::new(b));
    let all_prop = |x: u32, body: ThfExpr| ThfExpr::Forall(x, proposition_sort(), Box::new(body));
    let body = match ax {
        NeighborhoodAx::Consistent => all_prop(
            p,
            imp(
                holds(p),
                all_prop(
                    q,
                    imp(
                        every_world(ThfExpr::Iff(
                            Box::new(at(q)),
                            Box::new(ThfExpr::Not(Box::new(at(p)))),
                        )),
                        ThfExpr::Not(Box::new(holds(q))),
                    ),
                ),
            ),
        ),
        NeighborhoodAx::Monotone => all_prop(
            p,
            all_prop(
                q,
                imp(
                    ThfExpr::And(vec![holds(p), every_world(imp(at(p), at(q)))]),
                    holds(q),
                ),
            ),
        ),
        NeighborhoodAx::Necessitation => all_prop(p, imp(every_world(at(p)), holds(p))),
    };
    let mut f = ThfExpr::Forall(w, HoSort::W, Box::new(body));
    for &x in ps.iter().rev() {
        f = ThfExpr::Forall(x, HoSort::I, Box::new(f));
    }
    f
}

/// `(guard @ op @ params... @ at)`.
pub(crate) fn guard_atom(guard: &str, op: ThfExpr, params: Vec<ThfExpr>, at: ThfExpr) -> ThfExpr {
    let mut args = vec![op];
    args.extend(params);
    args.push(at);
    ThfExpr::apply(ThfExpr::Const(guard.to_string()), args)
}

/// `(acc @ op @ params... @ from @ to)`.
pub(crate) fn access_atom(
    acc: &str,
    op: ThfExpr,
    params: Vec<ThfExpr>,
    from: ThfExpr,
    to: ThfExpr,
) -> ThfExpr {
    let mut args = vec![op];
    args.extend(params);
    args.push(from);
    args.push(to);
    ThfExpr::apply(ThfExpr::Const(acc.to_string()), args)
}

/// One frame axiom for the relation `acc` of operator `op`, universally
/// closed over the operator's `params` extra arguments.  Variables are
/// numbered from 0 (each axiom is a closed formula of its own).
pub(crate) fn frame_axiom(acc: &str, op: &str, params: usize, ax: FrameAx) -> ThfExpr {
    let p: Vec<u32> = (0..params as u32).collect();
    let w = |i: u32| ThfExpr::Var(params as u32 + i);
    let r = |a: u32, b: u32| {
        access_atom(
            acc,
            ThfExpr::Const(op.to_string()),
            p.iter().map(|&v| ThfExpr::Var(v)).collect(),
            w(a),
            w(b),
        )
    };
    let imp = |a: ThfExpr, b: ThfExpr| ThfExpr::Imp(Box::new(a), Box::new(b));
    let (body, worlds) = match ax {
        FrameAx::Reflexive => (r(0, 0), 1),
        FrameAx::Symmetric => (imp(r(0, 1), r(1, 0)), 2),
        FrameAx::Transitive => (imp(ThfExpr::And(vec![r(0, 1), r(1, 2)]), r(0, 2)), 3),
        FrameAx::Euclidean => (imp(ThfExpr::And(vec![r(0, 1), r(0, 2)]), r(1, 2)), 3),
        FrameAx::Serial => (
            ThfExpr::Exists(params as u32 + 1, HoSort::W, Box::new(r(0, 1))),
            1,
        ),
    };
    let mut f = body;
    for i in (0..worlds).rev() {
        f = ThfExpr::Forall(params as u32 + i, HoSort::W, Box::new(f));
    }
    for &v in p.iter().rev() {
        f = ThfExpr::Forall(v, HoSort::I, Box::new(f));
    }
    f
}

#[cfg(all(test, feature = "external-prover"))]
mod tests {
    use super::*;

    #[test]
    fn base_constant_strips_only_numeric_arity_suffixes() {
        assert_eq!(base_constant("s__partition__7"), "s__partition");
        assert_eq!(base_constant("s__knows"), "s__knows");
        assert_eq!(base_constant("s__knows__m"), "s__knows__m");
    }

    #[test]
    fn base_constant_strips_sort_suffixes() {
        assert_eq!(base_constant("s__YearFn__1InFn"), "s__YearFn");
        assert_eq!(base_constant("s__p__0Re2InPred"), "s__p");
        assert_eq!(base_constant("s__partition__3__1InPred"), "s__partition");
        assert_eq!(base_constant("s__Fn__Pred"), "s__Fn__Pred");
        assert_eq!(base_constant("s__x__InFn"), "s__x__InFn");
    }

    #[test]
    fn interpreted_symbols_are_rigid() {
        let v = ModalVocab::get();
        assert!(v.is_rigid("$sum"));
        assert!(v.is_rigid("$less"));
        assert!(v.is_rigid("s__YearFn__1InFn"));
        assert!(!v.is_rigid("s__knows"));
    }

    #[test]
    fn configured_vocabulary() {
        let v = ModalVocab::get();
        assert!(v.is_operator("s__knows"));
        assert!(v.is_operator("s__holdsDuring"));
        assert!(v.is_operator("s__modalAttribute"));
        assert!(!v.is_operator("s__entails"));
        assert!(v.is_operator("s__doubts"));
        assert_eq!(v.neighborhood("s__doubts"), Some(&[][..]));
        assert_eq!(v.neighborhood("s__doubts__m"), Some(&[][..]));
        assert!(v.is_rigid("s__instance"));
        assert!(v.is_rigid("s__AdditionFn"));
        assert!(v.is_rigid("s__cooccur"));
        assert!(!v.is_rigid("s__located"));
        assert_eq!(v.system("s__knows"), ModalSystem::T);
        assert_eq!(v.system("s__Obligation"), ModalSystem::D4);
        assert_eq!(v.system("s__believes"), ModalSystem::D);
        assert_eq!(v.system("s__holdsDuring"), ModalSystem::K);
        assert_eq!(
            v.derived("s__Possibility"),
            Some((Derived::Diamond, "s__Necessity"))
        );
        assert_eq!(
            v.derived("s__Permission"),
            Some((Derived::Diamond, "s__Obligation"))
        );
        assert_eq!(
            v.derived("s__Prohibition"),
            Some((Derived::BoxNot, "s__Obligation"))
        );
        assert_eq!(
            v.derived("s__Unlikely"),
            Some((Derived::BoxNot, "s__Likely"))
        );
        assert_eq!(v.system("s__Likely"), ModalSystem::K);
        assert_eq!(
            v.neighborhood("s__Likely"),
            Some(&[NeighborhoodAx::Consistent, NeighborhoodAx::Monotone][..])
        );
        assert_eq!(v.neighborhood("s__Unlikely"), None);
        assert_eq!(v.neighborhood("s__Necessity"), None);
        assert_eq!(v.derived("s__Necessity"), None);
    }

    #[test]
    fn neighborhood_axiom_texts() {
        let nb = neighborhood_relation(0).unwrap();
        assert_eq!(nb.sort.thf(), "$i > (w > $o) > w > $o");
        let n = |ax| neighborhood_axiom(&nb.name, "s__Likely", 0, ax).thf();
        assert_eq!(
            n(NeighborhoodAx::Consistent),
            "(! [X2: w] : (! [X0: w > $o] : ((s__neighborhood1 @ s__Likely @ X0 @ X2) => \
             (! [X1: w > $o] : ((! [X3: w] : ((X1 @ X3) <=> (~ (X0 @ X3)))) => \
             (~ (s__neighborhood1 @ s__Likely @ X1 @ X2)))))))"
        );
        assert_eq!(
            n(NeighborhoodAx::Monotone),
            "(! [X2: w] : (! [X0: w > $o] : (! [X1: w > $o] : \
             (((s__neighborhood1 @ s__Likely @ X0 @ X2) & (! [X3: w] : ((X0 @ X3) => (X1 @ X3)))) => \
             (s__neighborhood1 @ s__Likely @ X1 @ X2)))))"
        );
        assert_eq!(
            n(NeighborhoodAx::Necessitation),
            "(! [X2: w] : (! [X0: w > $o] : ((! [X3: w] : (X0 @ X3)) => \
             (s__neighborhood1 @ s__Likely @ X0 @ X2))))"
        );
    }

    #[test]
    fn neighborhood_relations_by_parameter_count() {
        let nb = neighborhood_relation(1).unwrap();
        assert_eq!(nb.name, "s__neighborhood2");
        assert_eq!(nb.sort.thf(), "$i > $i > (w > $o) > w > $o");
        assert!(neighborhood_relation(3).is_none());
        assert_eq!(
            neighborhood_axiom(&nb.name, "s__doubts__m", 1, NeighborhoodAx::Necessitation).thf(),
            "(! [X4: $i] : (! [X2: w] : (! [X0: w > $o] : ((! [X3: w] : (X0 @ X3)) => \
             (s__neighborhood2 @ s__doubts__m @ X4 @ X0 @ X2)))))"
        );
    }

    #[test]
    fn neighborhood_axiom_letters() {
        assert_eq!(NeighborhoodAx::parse('D'), Some(NeighborhoodAx::Consistent));
        assert_eq!(NeighborhoodAx::parse('M'), Some(NeighborhoodAx::Monotone));
        assert_eq!(
            NeighborhoodAx::parse('N'),
            Some(NeighborhoodAx::Necessitation)
        );
        assert_eq!(
            NeighborhoodAx::parse('C'),
            None,
            "aggregation is not offered"
        );
    }

    #[test]
    fn accessibility_relations_by_parameter_count() {
        assert_eq!(accessibility(0).unwrap().sort.thf(), "$i > w > w > $o");
        let a2 = accessibility(1).unwrap();
        assert_eq!(a2.name, "s__accreln2");
        assert_eq!(a2.sort.thf(), "$i > $i > w > w > $o");
        assert_eq!(
            accessibility(2).unwrap().sort.thf(),
            "$i > $i > $i > w > w > $o"
        );
        assert!(accessibility(3).is_none());
    }

    #[test]
    fn frame_axiom_texts() {
        let op = "s__knows__m";
        assert_eq!(
            frame_axiom("s__accreln2", op, 1, FrameAx::Reflexive).thf(),
            "(! [X0: $i] : (! [X1: w] : (s__accreln2 @ s__knows__m @ X0 @ X1 @ X1)))"
        );
        assert_eq!(
            frame_axiom("s__accreln1", "s__Obligation", 0, FrameAx::Serial).thf(),
            "(! [X0: w] : (? [X1: w] : (s__accreln1 @ s__Obligation @ X0 @ X1)))"
        );
        assert_eq!(
            frame_axiom("s__accreln1", "s__Necessity", 0, FrameAx::Transitive).thf(),
            "(! [X0: w] : (! [X1: w] : (! [X2: w] : (((s__accreln1 @ s__Necessity @ X0 @ X1) \
             & (s__accreln1 @ s__Necessity @ X1 @ X2)) => (s__accreln1 @ s__Necessity @ X0 @ X2)))))"
        );
        assert_eq!(
            frame_axiom("s__accreln1", "s__M", 0, FrameAx::Symmetric).thf(),
            "(! [X0: w] : (! [X1: w] : ((s__accreln1 @ s__M @ X0 @ X1) => \
             (s__accreln1 @ s__M @ X1 @ X0))))"
        );
        assert_eq!(
            frame_axiom("s__accreln1", "s__M", 0, FrameAx::Euclidean).thf(),
            "(! [X0: w] : (! [X1: w] : (! [X2: w] : (((s__accreln1 @ s__M @ X0 @ X1) \
             & (s__accreln1 @ s__M @ X0 @ X2)) => (s__accreln1 @ s__M @ X1 @ X2)))))"
        );
    }

    #[test]
    fn systems_compose_frame_conditions() {
        assert!(ModalSystem::K.frame_axioms().is_empty());
        assert_eq!(
            ModalSystem::D4.frame_axioms(),
            &[FrameAx::Transitive, FrameAx::Serial]
        );
        assert_eq!(
            ModalSystem::S5.frame_axioms(),
            &[FrameAx::Reflexive, FrameAx::Euclidean]
        );
    }
}
