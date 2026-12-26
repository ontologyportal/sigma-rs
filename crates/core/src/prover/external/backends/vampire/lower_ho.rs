// crates/core/src/prover/external/backends/vampire/lower_ho.rs
//
// [`HoProblem`] (THF IR) -> FFI [`SysProblem`] lowering — the higher-order
// sibling of `lower.rs`: native Kernel data structures, no TPTP text
// round-trip.  Bi-sorted THF maps onto four FFI primitives:
//
//   * arrow sorts        — `SysSort::arrow` (compound-sort registry);
//   * HOL constants      — 0-ary typed functions AT their arrow sort;
//   * application        — `Term::hol_app` (curried `f @ x`);
//   * the `$o` boundary  — `Formula::from_bool_term` (a Boolean term in
//     formula position) and `Formula::as_bool_term` (FOOL: a compound
//     formula in a `$o` argument position).
//
// Lambdas never reach here: the THF lowering lambda-lifts `KappaFn` into
// defined predicates upstream (`trans/lower_thf.rs`), so a `Lam` is an
// upstream invariant violation and errors out rather than lowering.

use std::collections::HashMap;

use vampire_prover::{Options, SysFormula, SysFunction, SysProblem, SysSort, SysTerm};

use crate::trans::ir::{HoProblem, HoSort, ThfExpr};

/// Lower a THF problem into the FFI solver's native structures.
pub(crate) fn lower_ho_problem(p: &HoProblem, opts: Options) -> Result<SysProblem, String> {
    let mut out = SysProblem::new_tff(opts);

    // Declared constant name -> its HoSort (every constant the THF lowering
    // emits carries a declaration, so this is total for well-formed input).
    let decl_sorts: HashMap<&str, &HoSort> = p
        .decls()
        .iter()
        .map(|d| (d.name.as_str(), &d.sort))
        .collect();
    let mut cx = LowerCx {
        decl_sorts,
        sorts: HashMap::new(),
        consts: HashMap::new(),
        var_sorts: HashMap::new(),
    };

    // Every formula is type-checked before any of it reaches Vampire: its
    // term sharing throws a C++ exception on an ill-typed application, and
    // an exception crossing the FFI boundary aborts the whole process.  An
    // ill-typed axiom is dropped; an ill-typed conjecture fails the problem.
    for ax in p.axioms() {
        match check_formula(&cx.decl_sorts, ax) {
            Ok(()) => {}
            Err(Reject::IllTyped(_)) => continue,
            Err(Reject::Fatal(msg)) => return Err(msg),
        }
        let f = cx.formula(ax)?;
        out.with_axiom(f);
    }
    if let Some(c) = p.conjecture_ref() {
        match check_formula(&cx.decl_sorts, c) {
            Ok(()) => {}
            Err(Reject::IllTyped(why)) => return Err(format!("ill-typed conjecture: {why}")),
            Err(Reject::Fatal(msg)) => return Err(msg),
        }
        let f = cx.formula(c)?;
        out.conjecture(f);
    }
    Ok(out)
}

/// Why a formula cannot be handed to Vampire.
#[derive(Debug, PartialEq)]
enum Reject {
    /// The formula is ill-typed; only it is affected.
    IllTyped(String),
    /// The problem as a whole cannot be lowered (e.g. it needs arithmetic).
    Fatal(String),
}

/// Type-check `e` in formula position, as Vampire's sort inference would.
fn check_formula(decls: &HashMap<&str, &HoSort>, e: &ThfExpr) -> Result<(), Reject> {
    let mut vars = HashMap::new();
    expect_o(decls, &mut vars, e)
}

fn expect_o(
    decls: &HashMap<&str, &HoSort>,
    vars: &mut HashMap<u32, HoSort>,
    e: &ThfExpr,
) -> Result<(), Reject> {
    match sort_of(decls, vars, e)? {
        HoSort::O => Ok(()),
        s => Err(Reject::IllTyped(format!(
            "`{}` is {}, not $o",
            e.thf(),
            s.thf()
        ))),
    }
}

/// The sort of `e`: a constant's declared sort, a variable's binder sort,
/// the result sort of an application whose argument matches the head's
/// argument sort, and `$o` for every connective, quantifier and equality.
fn sort_of(
    decls: &HashMap<&str, &HoSort>,
    vars: &mut HashMap<u32, HoSort>,
    e: &ThfExpr,
) -> Result<HoSort, Reject> {
    match e {
        ThfExpr::True | ThfExpr::False => Ok(HoSort::O),
        ThfExpr::Const(name) => {
            if name.starts_with('$') || name.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
                return Err(Reject::Fatal(format!(
                    "THF arithmetic (`{name}`) needs a Vampire with THF arithmetic: \
                     use the subprocess backend"
                )));
            }
            decls
                .get(name.as_str())
                .map(|s| (*s).clone())
                .ok_or_else(|| Reject::Fatal(format!("undeclared THF constant `{name}`")))
        }
        ThfExpr::Var(i) => vars
            .get(i)
            .cloned()
            .ok_or_else(|| Reject::IllTyped(format!("unbound variable X{i}"))),
        ThfExpr::App(f, a) => {
            let head = sort_of(decls, vars, f)?;
            let arg = sort_of(decls, vars, a)?;
            match head {
                HoSort::Fn(from, to) if *from == arg => Ok(*to),
                HoSort::Fn(from, _) => Err(Reject::IllTyped(format!(
                    "`{}` takes {}, but `{}` is {}",
                    f.thf(),
                    from.thf(),
                    a.thf(),
                    arg.thf()
                ))),
                other => Err(Reject::IllTyped(format!(
                    "`{}` is {}, not a function",
                    f.thf(),
                    other.thf()
                ))),
            }
        }
        ThfExpr::Not(a) => expect_o(decls, vars, a).map(|()| HoSort::O),
        ThfExpr::And(es) | ThfExpr::Or(es) => {
            for x in es {
                expect_o(decls, vars, x)?;
            }
            Ok(HoSort::O)
        }
        ThfExpr::Imp(a, b) | ThfExpr::Iff(a, b) => {
            expect_o(decls, vars, a)?;
            expect_o(decls, vars, b).map(|()| HoSort::O)
        }
        ThfExpr::Eq(a, b) => {
            let sa = sort_of(decls, vars, a)?;
            let sb = sort_of(decls, vars, b)?;
            if sa != sb {
                return Err(Reject::IllTyped(format!(
                    "`{}` is {} but `{}` is {}",
                    a.thf(),
                    sa.thf(),
                    b.thf(),
                    sb.thf()
                )));
            }
            Ok(HoSort::O)
        }
        ThfExpr::Forall(v, sort, body) | ThfExpr::Exists(v, sort, body) => {
            let saved = vars.insert(*v, sort.clone());
            let r = expect_o(decls, vars, body);
            restore_var(vars, *v, saved);
            r.map(|()| HoSort::O)
        }
        ThfExpr::Lam(..) => Err(Reject::Fatal(
            "lambda reached the native HOL lowering (KappaFn is lambda-lifted upstream)"
                .to_string(),
        )),
    }
}

fn restore_var(map: &mut HashMap<u32, HoSort>, v: u32, saved: Option<HoSort>) {
    match saved {
        Some(s) => {
            map.insert(v, s);
        }
        None => {
            map.remove(&v);
        }
    }
}

struct LowerCx<'a> {
    decl_sorts: HashMap<&'a str, &'a HoSort>,
    /// HoSort -> registered FFI sort (arrow registration is per-problem
    /// idempotent but not free; memoise).
    sorts: HashMap<HoSort, SysSort>,
    /// Constant name -> its registered 0-ary typed function.
    consts: HashMap<String, SysFunction>,
    /// In-scope binder sorts (variable index -> HoSort), maintained with
    /// save/restore around quantifier bodies: a VARIABLE-headed application
    /// (`P @ X`) needs its binder's arrow sort passed explicitly.
    var_sorts: HashMap<u32, HoSort>,
}

impl<'a> LowerCx<'a> {
    fn sort(&mut self, s: &HoSort) -> SysSort {
        if let Some(hit) = self.sorts.get(s) {
            return hit.clone();
        }
        let lowered = match s {
            HoSort::I => SysSort::default_sort(),
            HoSort::O => SysSort::bool_sort(),
            HoSort::W => SysSort::new(crate::trans::ir::WORLD_SORT),
            HoSort::Int => SysSort::int(),
            HoSort::Rat => SysSort::rational(),
            HoSort::Real => SysSort::real(),
            HoSort::Fn(a, b) => {
                let fa = self.sort(a);
                let fb = self.sort(b);
                SysSort::arrow(&fa, &fb)
            }
        };
        self.sorts.insert(s.clone(), lowered.clone());
        lowered
    }

    fn constant(&mut self, name: &str) -> Result<SysTerm, String> {
        if let Some(f) = self.consts.get(name) {
            return Ok(f.with(()));
        }
        if name.starts_with('$') || name.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            return Err(format!(
                "THF arithmetic (`{name}`) needs a Vampire with THF arithmetic: \
                 use the subprocess backend"
            ));
        }
        let sort = self
            .decl_sorts
            .get(name)
            .map(|s| (*s).clone())
            .ok_or_else(|| format!("undeclared THF constant `{name}`"))?;
        let ffi_sort = self.sort(&sort);
        let f = SysFunction::typed(name, &[], ffi_sort);
        let t = f.with(());
        self.consts.insert(name.to_string(), f);
        Ok(t)
    }

    /// An expression in FORMULA position.
    fn formula(&mut self, e: &ThfExpr) -> Result<SysFormula, String> {
        Ok(match e {
            ThfExpr::True => SysFormula::new_true(),
            ThfExpr::False => SysFormula::new_false(),
            ThfExpr::Not(a) => SysFormula::new_not(self.formula(a)?),
            ThfExpr::And(es) => match es.len() {
                0 => SysFormula::new_true(),
                1 => self.formula(&es[0])?,
                _ => {
                    let parts = es
                        .iter()
                        .map(|x| self.formula(x))
                        .collect::<Result<Vec<_>, _>>()?;
                    SysFormula::new_and(&parts)
                }
            },
            ThfExpr::Or(es) => match es.len() {
                0 => SysFormula::new_false(),
                1 => self.formula(&es[0])?,
                _ => {
                    let parts = es
                        .iter()
                        .map(|x| self.formula(x))
                        .collect::<Result<Vec<_>, _>>()?;
                    SysFormula::new_or(&parts)
                }
            },
            ThfExpr::Imp(a, b) => self.formula(a)?.imp(self.formula(b)?),
            ThfExpr::Iff(a, b) => self.formula(a)?.iff(self.formula(b)?),
            // An equality at the sort of its sides (checked equal by
            // `check_formula`): `$i` mostly, but `$o` and arrows occur.
            ThfExpr::Eq(a, b) => {
                let mut vars = self.var_sorts.clone();
                let sort = match sort_of(&self.decl_sorts, &mut vars, a) {
                    Ok(s) => self.sort(&s),
                    Err(Reject::IllTyped(m) | Reject::Fatal(m)) => return Err(m),
                };
                SysFormula::new_eq_typed(self.term(a)?, self.term(b)?, sort)
            }
            ThfExpr::Forall(v, sort, body) => {
                let s = self.sort(sort);
                let saved = self.var_sorts.insert(*v, sort.clone());
                let lowered = self.formula(body)?;
                restore_var(&mut self.var_sorts, *v, saved);
                SysFormula::new_forall_typed(*v, s, lowered)
            }
            ThfExpr::Exists(v, sort, body) => {
                let s = self.sort(sort);
                let saved = self.var_sorts.insert(*v, sort.clone());
                let lowered = self.formula(body)?;
                restore_var(&mut self.var_sorts, *v, saved);
                SysFormula::new_exists_typed(*v, s, lowered)
            }
            // A `$o` atom: an application spine, a Boolean variable, or a
            // Boolean constant — a term wrapped into formula position.
            ThfExpr::App(..) | ThfExpr::Const(_) | ThfExpr::Var(_) => {
                let t = self.term(e)?;
                SysFormula::from_bool_term(&t)
            }
            ThfExpr::Lam(..) => {
                return Err("lambda reached the native HOL lowering \
                            (KappaFn is lambda-lifted upstream)"
                    .to_string())
            }
        })
    }

    /// An expression in TERM position.
    fn term(&mut self, e: &ThfExpr) -> Result<SysTerm, String> {
        Ok(match e {
            ThfExpr::Const(name) => self.constant(name)?,
            ThfExpr::Var(i) => SysTerm::new_var(*i),
            ThfExpr::App(f, a) => {
                let arg = self.term(a)?;
                // A VARIABLE head has no inferable sort: pass its binder's
                // arrow sort explicitly.  Proper-term heads (constants,
                // nested applications) infer their own.
                if let ThfExpr::Var(i) = &**f {
                    let hs = self
                        .var_sorts
                        .get(i)
                        .cloned()
                        .ok_or_else(|| format!("unbound variable X{i} in head position"))?;
                    let ffi_hs = self.sort(&hs);
                    let head = SysTerm::new_var(*i);
                    head.hol_app_sorted(&ffi_hs, &arg)
                } else {
                    let head = self.term(f)?;
                    head.hol_app(&arg)
                }
            }
            ThfExpr::Lam(..) => {
                return Err("lambda reached the native HOL lowering \
                            (KappaFn is lambda-lifted upstream)"
                    .to_string())
            }
            // FOOL: a compound formula in a `$o` argument position
            // (e.g. `knows @ a @ (p & q)`).
            other => {
                let f = self.formula(other)?;
                f.as_bool_term()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trans::ir::ThfConst;

    fn c(name: &str) -> ThfExpr {
        ThfExpr::Const(name.to_string())
    }

    fn app(f: ThfExpr, a: ThfExpr) -> ThfExpr {
        ThfExpr::App(Box::new(f), Box::new(a))
    }

    fn arrow(a: HoSort, b: HoSort) -> HoSort {
        HoSort::Fn(Box::new(a), Box::new(b))
    }

    /// `p : $i > $o`, `a : $i`, `q : $o`.
    fn problem() -> HoProblem {
        let mut p = HoProblem::new();
        for (name, sort) in [
            ("p", arrow(HoSort::I, HoSort::O)),
            ("a", HoSort::I),
            ("q", HoSort::O),
        ] {
            p.declare(ThfConst {
                name: name.to_string(),
                sort,
            });
        }
        p
    }

    fn check(p: &HoProblem, e: &ThfExpr) -> Result<(), Reject> {
        let decls = p
            .decls()
            .iter()
            .map(|d| (d.name.as_str(), &d.sort))
            .collect();
        check_formula(&decls, e)
    }

    #[test]
    fn a_well_typed_application_passes() {
        let p = problem();
        assert_eq!(check(&p, &app(c("p"), c("a"))), Ok(()));
        let x = ThfExpr::Forall(0, HoSort::I, Box::new(app(c("p"), ThfExpr::Var(0))));
        assert_eq!(check(&p, &x), Ok(()));
    }

    #[test]
    fn an_argument_of_the_wrong_sort_is_ill_typed() {
        let p = problem();
        assert!(matches!(
            check(&p, &app(c("p"), c("q"))),
            Err(Reject::IllTyped(_))
        ));
        let x = ThfExpr::Forall(0, HoSort::O, Box::new(app(c("p"), ThfExpr::Var(0))));
        assert!(matches!(check(&p, &x), Err(Reject::IllTyped(_))));
    }

    #[test]
    fn applying_a_non_function_or_equating_mixed_sorts_is_ill_typed() {
        let p = problem();
        assert!(matches!(
            check(&p, &app(c("a"), c("a"))),
            Err(Reject::IllTyped(_))
        ));
        let eq = ThfExpr::Eq(Box::new(c("a")), Box::new(c("q")));
        assert!(matches!(check(&p, &eq), Err(Reject::IllTyped(_))));
        // A `$i` term in formula position.
        assert!(matches!(check(&p, &c("a")), Err(Reject::IllTyped(_))));
    }

    #[test]
    fn an_ill_typed_axiom_is_dropped_instead_of_aborting_the_process() {
        // `p @ q` makes Vampire's term sharing throw a C++ exception; across
        // the FFI that aborted sumo ("Rust cannot catch foreign exceptions").
        let mut p = problem();
        p.with_axiom(app(c("p"), c("q")));
        p.with_axiom(app(c("p"), c("a")));
        p.conjecture(app(c("p"), c("a")));
        assert!(lower_ho_problem(&p, Options::new()).is_ok());

        let mut bad = problem();
        bad.conjecture(app(c("p"), c("q")));
        let err = lower_ho_problem(&bad, Options::new())
            .err()
            .expect("rejected");
        assert!(err.starts_with("ill-typed conjecture"), "{err}");
    }

    #[test]
    fn an_equality_between_booleans_lowers() {
        let mut p = problem();
        p.with_axiom(ThfExpr::Eq(Box::new(c("q")), Box::new(c("q"))));
        p.conjecture(app(c("p"), c("a")));
        assert!(lower_ho_problem(&p, Options::new()).is_ok());
    }
}
