// crates/core/src/trans/ir/ho.rs
//
// HIGHER-ORDER (THF / TH0) IR — the sibling of the first-order `ir` types.
//
// Deliberately a SEPARATE carve-out: nothing here extends `Sort` / `Term` /
// `Formula`, so every existing first-order consumer (emitters, FFI lowering,
// caches) is untouched by construction.  The FO pipeline can always be
// EMBEDDED into this one (a total, mechanical lift); nothing flows back.
//
// One unified expression type: in THF the term/formula distinction collapses
// (a formula is a term at `$o`), so `ThfExpr` mirrors the THF grammar
// 1-to-1 — each variant emits exactly one THF construct, and the emitter is
// a plain structural fold with no rewriting.  Typing discipline is the
// phase-1 bi-sorted scheme: `$i`, `$o`, and arrows over them (SUMO's class
// taxonomy stays as `instance` guards, exactly like the FOF encoding), plus
// `$int` / `$rat` / `$real` when THF arithmetic is on.

#[cfg(feature = "external-prover")]
#[cfg(feature = "external-prover")]
use crate::types::SentenceId;
#[cfg(feature = "external-prover")]
use std::collections::HashSet;
#[cfg(feature = "external-prover")]
use std::fmt::Write as _;

/// A TH0 sort: `$i`, `$o`, the declared world sort `w`, or a
/// (right-associated, curried) arrow.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum HoSort {
    /// The individual sort `$i`.
    I,
    /// The Boolean sort `$o`.
    O,
    /// The possible-worlds sort `w` of the modal (Kripke) encoding
    /// (`trans/lower_modal.rs`); a declared `$tType`.
    W,
    /// `$int` (THF arithmetic, `TranslationLayer::set_thf_arith`).
    Int,
    /// `$rat` (THF arithmetic).
    Rat,
    /// `$real` (THF arithmetic).
    Real,
    /// `σ > τ`.
    Fn(Box<HoSort>, Box<HoSort>),
}

/// The name of the declared world sort [`HoSort::W`].
#[cfg(feature = "external-prover")]
pub const WORLD_SORT: &str = "w";

impl HoSort {
    /// Split a curried arrow into its argument sorts and final result sort
    /// (`a > b > c` -> `([a, b], c)`); a non-arrow sort has no arguments.
    #[cfg(feature = "modal")]
    pub fn uncurry(&self) -> (Vec<HoSort>, HoSort) {
        let mut args = Vec::new();
        let mut cur = self;
        while let HoSort::Fn(a, b) = cur {
            args.push((**a).clone());
            cur = b;
        }
        (args, cur.clone())
    }

    /// `args₀ > args₁ > … > ret` (right-associated).
    pub fn curry(args: &[HoSort], ret: HoSort) -> HoSort {
        args.iter()
            .rev()
            .fold(ret, |acc, a| HoSort::Fn(Box::new(a.clone()), Box::new(acc)))
    }

    /// The THF rendering.  Arrows are parenthesized when they appear in
    /// argument position (`($i > $o) > $i`), bare otherwise.
    #[cfg(feature = "external-prover")]
    pub fn thf(&self) -> String {
        match self {
            HoSort::I => "$i".to_string(),
            HoSort::O => "$o".to_string(),
            HoSort::W => WORLD_SORT.to_string(),
            HoSort::Int => "$int".to_string(),
            HoSort::Rat => "$rat".to_string(),
            HoSort::Real => "$real".to_string(),
            HoSort::Fn(a, b) => {
                let left = match **a {
                    HoSort::Fn(..) => format!("({})", a.thf()),
                    _ => a.thf(),
                };
                format!("{} > {}", left, b.thf())
            }
        }
    }
}

impl From<crate::trans::Sort> for HoSort {
    /// The THF sort of a first-order (TFF) sort: `Individual` is `$i`.
    fn from(s: crate::trans::Sort) -> Self {
        use crate::trans::Sort;
        match s {
            Sort::Individual => HoSort::I,
            Sort::Integer => HoSort::Int,
            Sort::Rational => HoSort::Rat,
            Sort::Real => HoSort::Real,
        }
    }
}

/// A declared THF constant: `thf(<name>_tp, type, <name>: <sort>).`
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ThfConst {
    pub name: String,
    pub sort: HoSort,
}

/// The unified THF expression.  Formulas are expressions at `$o`; terms at
/// `$i` (or arrows).  Each variant is one THF construct — emission is 1-to-1.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ThfExpr {
    /// A named constant (`s__part`, `s__Bill`, `s__part__m`, `n__42`).
    Const(String),
    /// A variable, emitted `X<n>`.
    Var(u32),
    /// Application `f @ x` (curried; spines flatten on emission).
    App(Box<ThfExpr>, Box<ThfExpr>),
    /// Lambda `^[X<n>: σ]: body`.
    #[cfg(feature = "external-prover")]
    Lam(u32, HoSort, Box<ThfExpr>),
    Not(Box<ThfExpr>),
    And(Vec<ThfExpr>),
    Or(Vec<ThfExpr>),
    Imp(Box<ThfExpr>, Box<ThfExpr>),
    Iff(Box<ThfExpr>, Box<ThfExpr>),
    Eq(Box<ThfExpr>, Box<ThfExpr>),
    Forall(u32, HoSort, Box<ThfExpr>),
    Exists(u32, HoSort, Box<ThfExpr>),
    True,
    False,
}

impl ThfExpr {
    /// Apply `head` to `args` left-to-right (curried spine).
    pub fn apply(head: ThfExpr, args: Vec<ThfExpr>) -> ThfExpr {
        args.into_iter()
            .fold(head, |f, a| ThfExpr::App(Box::new(f), Box::new(a)))
    }

    /// Render as THF text.  Conservative parenthesization: every composite
    /// is wrapped, application spines flatten to `(f @ a @ b)`.
    #[cfg(feature = "external-prover")]
    pub fn thf(&self) -> String {
        match self {
            ThfExpr::Const(n) => n.clone(),
            ThfExpr::Var(i) => format!("X{i}"),
            ThfExpr::App(..) => {
                // Flatten the spine for `(f @ a @ b)` readability.
                let mut spine = Vec::new();
                let mut cur = self;
                while let ThfExpr::App(f, a) = cur {
                    spine.push(a);
                    cur = f;
                }
                let mut s = format!("({}", cur.thf());
                for a in spine.iter().rev() {
                    let _ = write!(s, " @ {}", a.thf());
                }
                s.push(')');
                s
            }
            ThfExpr::Lam(v, sort, body) => {
                format!("(^ [X{v}: {}] : {})", sort.thf(), body.thf())
            }
            ThfExpr::Not(e) => format!("(~ {})", e.thf()),
            ThfExpr::And(es) => Self::assoc("&", es),
            ThfExpr::Or(es) => Self::assoc("|", es),
            ThfExpr::Imp(a, b) => format!("({} => {})", a.thf(), b.thf()),
            ThfExpr::Iff(a, b) => format!("({} <=> {})", a.thf(), b.thf()),
            ThfExpr::Eq(a, b) => format!("({} = {})", a.thf(), b.thf()),
            ThfExpr::Forall(v, sort, body) => {
                format!("(! [X{v}: {}] : {})", sort.thf(), body.thf())
            }
            ThfExpr::Exists(v, sort, body) => {
                format!("(? [X{v}: {}] : {})", sort.thf(), body.thf())
            }
            ThfExpr::True => "$true".to_string(),
            ThfExpr::False => "$false".to_string(),
        }
    }

    #[cfg(feature = "external-prover")]
    fn assoc(op: &str, es: &[ThfExpr]) -> String {
        match es {
            [] => "$true".to_string(),
            [one] => one.thf(),
            _ => {
                let mut s = String::from("(");
                for (i, e) in es.iter().enumerate() {
                    if i > 0 {
                        let _ = write!(s, " {op} ");
                    }
                    s.push_str(&e.thf());
                }
                s.push(')');
                s
            }
        }
    }
}

/// A complete THF problem: constant declarations, axioms (paired with their
/// origin sentences via `sid_map`, exactly like the FO `Problem`), and an
/// optional conjecture.
#[cfg(feature = "external-prover")]
#[derive(Debug, Clone, Default)]
pub struct HoProblem {
    /// Declared base types (`thf(<t>_tp, type, <t>: $tType).`), in order.
    types: Vec<String>,
    decls: Vec<ThfConst>,
    decl_names: HashSet<String>,
    axioms: Vec<ThfExpr>,
    conjecture: Option<ThfExpr>,
}

#[cfg(feature = "external-prover")]
impl HoProblem {
    pub fn new() -> Self {
        Self::default()
    }

    /// Declare a base type (`<name>: $tType`); deduped by name.
    pub fn declare_type(&mut self, name: &str) {
        if !self.types.iter().any(|t| t == name) {
            self.types.push(name.to_string());
        }
    }

    /// The declared base types, in declaration order.
    pub fn types(&self) -> &[String] {
        &self.types
    }

    /// Declare a constant; deduped by name (first declaration wins).
    pub fn declare(&mut self, c: ThfConst) {
        if self.decl_names.insert(c.name.clone()) {
            self.decls.push(c);
        }
    }

    /// Whether every constant in `decls` is either new to the problem or
    /// already declared at the same sort.  A formula failing this is
    /// ill-typed in the problem (one constant cannot have two sorts).
    pub fn declares_consistently(&self, decls: &[ThfConst]) -> bool {
        decls.iter().all(|d| {
            !self.decl_names.contains(&d.name)
                || self
                    .decls
                    .iter()
                    .any(|e| e.name == d.name && e.sort == d.sort)
        })
    }

    pub fn with_axiom(&mut self, e: ThfExpr) {
        self.axioms.push(e);
    }

    pub fn conjecture(&mut self, e: ThfExpr) {
        self.conjecture = Some(e);
    }

    pub fn axioms(&self) -> &[ThfExpr] {
        &self.axioms
    }

    pub fn conjecture_ref(&self) -> Option<&ThfExpr> {
        self.conjecture.as_ref()
    }

    pub fn decls(&self) -> &[ThfConst] {
        &self.decls
    }

    /// The full THF text with the standard `kb_<sid>` axiom naming: the
    /// shared [`assemble_tptp_indexed`](crate::trans::assemble::assemble_tptp_indexed)
    /// with default options (repeats suffixed `_v<n>`, unmapped axioms
    /// `kb_anon_<i>`).
    pub fn to_thf(&self, sid_map: &[SentenceId], conjecture_name: &str) -> String {
        crate::trans::assemble::assemble_tptp_indexed(
            self,
            sid_map,
            &crate::trans::assemble::AssemblyOpts {
                conjecture_name,
                ..Default::default()
            },
            None,
        )
    }
}

// -- Tests ---------------------------------------------------------------------

#[cfg(all(test, feature = "external-prover"))]
mod tests {
    use super::*;

    #[test]
    fn sorts_render_with_argument_parens() {
        let s = HoSort::curry(&[HoSort::I, HoSort::O], HoSort::O);
        assert_eq!(s.thf(), "$i > $o > $o");
        let k = HoSort::Fn(
            Box::new(HoSort::Fn(Box::new(HoSort::I), Box::new(HoSort::O))),
            Box::new(HoSort::I),
        );
        assert_eq!(k.thf(), "($i > $o) > $i");
    }

    #[test]
    fn application_spines_flatten() {
        let e = ThfExpr::apply(
            ThfExpr::Const("s__knows".into()),
            vec![ThfExpr::Const("s__Bill".into()), ThfExpr::Var(0)],
        );
        assert_eq!(e.thf(), "(s__knows @ s__Bill @ X0)");
    }

    #[test]
    fn lambda_and_quantifiers() {
        let body = ThfExpr::apply(ThfExpr::Const("s__p".into()), vec![ThfExpr::Var(1)]);
        let lam = ThfExpr::Lam(1, HoSort::I, Box::new(body.clone()));
        assert_eq!(lam.thf(), "(^ [X1: $i] : (s__p @ X1))");
        let q = ThfExpr::Exists(2, HoSort::O, Box::new(ThfExpr::Var(2)));
        assert_eq!(q.thf(), "(? [X2: $o] : X2)");
    }

    #[test]
    fn conflicting_declarations_are_detected() {
        let mut p = HoProblem::new();
        let c = |sort| ThfConst {
            name: "s__p".into(),
            sort,
        };
        p.declare(c(HoSort::curry(&[HoSort::I], HoSort::O)));
        assert!(p.declares_consistently(&[c(HoSort::curry(&[HoSort::I], HoSort::O))]));
        assert!(!p.declares_consistently(&[c(HoSort::curry(&[HoSort::I, HoSort::I], HoSort::O))]));
        assert!(p.declares_consistently(&[ThfConst {
            name: "s__q".into(),
            sort: HoSort::Int,
        }]));
    }

    #[test]
    fn connectives_and_problem_assembly() {
        let mut p = HoProblem::new();
        p.declare(ThfConst {
            name: "s__q".into(),
            sort: HoSort::O,
        });
        p.declare(ThfConst {
            name: "s__q".into(),
            sort: HoSort::I,
        }); // deduped
        p.with_axiom(ThfExpr::And(vec![
            ThfExpr::Const("s__q".into()),
            ThfExpr::Not(Box::new(ThfExpr::False)),
        ]));
        p.conjecture(ThfExpr::Const("s__q".into()));
        let text = p.to_thf(&[SentenceId::from(7u64)], "query_0");
        assert!(text.contains("thf(s__q_tp, type, s__q: $o)."), "{text}");
        assert_eq!(
            text.matches("_tp, type,").count(),
            1,
            "dedup failed: {text}"
        );
        assert!(
            text.contains("thf(kb_7, axiom, (s__q & (~ $false)))."),
            "{text}"
        );
        assert!(text.contains("thf(query_0, conjecture, s__q)."), "{text}");
    }
}
