//! Type-hypothesis injection from `domain` axioms (preProcess stage).

use std::collections::{HashMap, HashSet};

use smallvec::smallvec;

use super::subst::{collect_conjuncts, decompose_implication};
use crate::parse::ast::OpKind;
use crate::semantics::consts::ROOT_SYMBOL;
use crate::semantics::types::{RelationDomain, Scope};
use crate::semantics::SemanticLayer;
use crate::syntactic::SyntacticLayer;
use crate::types::{Element, ElementVec, InternedSym, SentenceId, Symbol, SymbolId};

/// For each implication in `seed`, scan every use of free variables in
/// predicate/function argument positions, look up `domain(rel)[pos]` for
/// each use, pick the most-specific class across all uses of a variable,
/// and synthesise `(instance ?V C)` guards in the antecedent for variables
/// not already guarded by an equal-or-more-specific class.  Suppresses each
/// modified original.
///
/// Returns the freshly-allocated synthetic implication SIDs.
pub(crate) fn inject_domain_guards(
    semantic: &SemanticLayer,
    seed: &[SentenceId],
    suppressed: &mut HashSet<SentenceId>,
) -> Vec<SentenceId> {
    let Some(instance_id) = semantic.syntactic.sym_id("instance") else {
        return Vec::new();
    };

    // Phase 1 — plan injections under immutable access.
    struct Plan {
        sid: SentenceId,
        ant_sid: SentenceId,
        con_sid: SentenceId,
        /// (var_id, class_id) pairs to synthesize as `(instance ?V C)` conjuncts.
        guards: Vec<(SymbolId, SymbolId)>,
    }
    let mut plans: Vec<Plan> = Vec::new();

    for &sid in seed {
        if suppressed.contains(&sid) {
            continue;
        }

        let Some((ant_sid, con_sid)) = decompose_implication(&semantic.syntactic, sid) else {
            continue;
        };

        let guards = domain_guards(semantic, sid, ant_sid, Scope::Base);
        if !guards.is_empty() {
            plans.push(Plan {
                sid,
                ant_sid,
                con_sid,
                guards,
            });
        }
    }

    // Phase 2 — apply plans with mutable access to the synthetic store.
    let mut new_sids: Vec<SentenceId> = Vec::new();
    let syntactic = &semantic.syntactic;
    for plan in plans {
        let guard_sids: Vec<SentenceId> = plan
            .guards
            .into_iter()
            .map(|(var_id, class_id)| {
                let instance_sym = syntactic
                    .sym_name(instance_id)
                    .expect("`instance` symbol interned");
                let class_sym = syntactic
                    .sym_name(class_id)
                    .expect("guard class symbol interned");
                let elems: ElementVec = smallvec![
                    Element::Symbol(InternedSym(instance_sym)),
                    Element::Variable {
                        id: var_id,
                        name: String::new(),
                        is_row: false,
                        var_index: 0
                    },
                    Element::Symbol(InternedSym(class_sym)),
                ];
                syntactic.push_synthetic_sentence(elems, plan.sid)
            })
            .collect();

        let existing_conjuncts = collect_conjuncts(syntactic, plan.ant_sid);

        // New antecedent: (and guard1 ... guardN existing_conjuncts...).
        let mut and_elems: ElementVec =
            ElementVec::with_capacity(1 + guard_sids.len() + existing_conjuncts.len());
        and_elems.push(Element::Op(OpKind::And));
        for &gs in &guard_sids {
            and_elems.push(Element::Sub(gs));
        }
        for &cs in &existing_conjuncts {
            and_elems.push(Element::Sub(cs));
        }
        let new_ant_sid = syntactic.push_synthetic_sentence(and_elems, plan.sid);

        // New implication: (=> new_ant con).
        let impl_elems: ElementVec = smallvec![
            Element::Op(OpKind::Implies),
            Element::Sub(new_ant_sid),
            Element::Sub(plan.con_sid),
        ];
        let new_impl_sid = syntactic.push_synthetic_sentence(impl_elems, plan.sid);

        // Suppress the original plus the intermediate fragments (augmented
        // antecedent + each guard): emitted standalone they are contradictory
        // bare conjunctions; they remain inlined via `new_impl_sid`.
        suppressed.insert(plan.sid);
        suppressed.insert(new_ant_sid);
        for gs in guard_sids {
            suppressed.insert(gs);
        }
        new_sids.push(new_impl_sid);
    }

    new_sids
}

/// Find the missing instance guards for the free variables of an implication.
pub(in crate::trans) fn domain_guards(
    semantic: &SemanticLayer,
    sid: SentenceId,
    antecedent: SentenceId,
    scope: Scope,
) -> Vec<(SymbolId, SymbolId)> {
    let instance_id = Symbol::hash_name("instance");
    let mut uses = HashMap::new();
    collect_var_uses(semantic, sid, scope, &mut uses);
    let existing = collect_instance_guards(&semantic.syntactic, antecedent, instance_id);
    let mut guards = Vec::new();
    for (variable, classes) in uses {
        let Some(class) = most_specific(semantic, &classes, scope) else {
            continue;
        };
        if existing.get(&variable).is_some_and(|guards| {
            guards
                .iter()
                .any(|&guard| semantic.has_ancestor_scoped(guard, class, scope))
        }) {
            continue;
        }
        guards.push((variable, class));
    }
    guards.sort_unstable();
    guards
}

/// The classes each variable is already typed at by a positive conjunct of
/// `antecedent`: a direct argument of a predicate whose domain declares that
/// position.  The predicate's domain axiom derives those `instance` facts, so
/// a guard one of them implies adds nothing but search.
pub(in crate::trans) fn antecedent_types(
    semantic: &SemanticLayer,
    antecedent: SentenceId,
    scope: Scope,
) -> HashMap<SymbolId, Vec<SymbolId>> {
    let syntactic = &semantic.syntactic;
    let mut out: HashMap<SymbolId, Vec<SymbolId>> = HashMap::new();
    for conjunct in collect_conjuncts(syntactic, antecedent) {
        let Some(sentence) = syntactic.sentence(conjunct) else {
            continue;
        };
        let Some(Element::Symbol(head)) = sentence.elements.first() else {
            continue;
        };
        if !semantic.is_predicate_scoped(head.id(), scope) {
            continue;
        }
        let domain = semantic.domain_scoped(head.id(), scope);
        for (i, elem) in sentence.elements[1..].iter().enumerate() {
            if let (Element::Variable { id, .. }, Some(RelationDomain::Domain(class))) =
                (elem, domain.get(i))
            {
                out.entry(*id).or_default().push(*class);
            }
        }
    }
    out
}

/// Walk the sentence tree rooted at `sid`, recording every
/// `(var_id, domain(rel)[pos].id())` pair where a variable appears as an
/// argument to a Symbol-headed atom.  Quantifier scopes (`forall`/`exists`)
/// are not recursed into — bound vars there have distinct SymbolIds and
/// would not match any root-scope antecedent variable.
fn collect_var_uses(
    semantic: &SemanticLayer,
    sid: SentenceId,
    scope: Scope,
    out: &mut HashMap<SymbolId, Vec<SymbolId>>,
) {
    let syntactic = &semantic.syntactic;
    let Some(sentence) = syntactic.sentence(sid) else {
        return;
    };
    let first = sentence.elements.first();
    match first {
        Some(Element::Symbol(head_sym)) => {
            let head_id = head_sym.id();
            // Snapshot the domain so subsequent recursive calls don't reborrow.
            let domain = semantic.domain_scoped(head_id, scope);
            for (i, elem) in sentence.elements[1..].iter().enumerate() {
                match elem {
                    // Requiring an explicit Entity fact would block rules
                    // used to derive that fact.
                    Element::Variable { id, .. } => match domain.get(i) {
                        Some(RelationDomain::Domain(class)) if *class != ROOT_SYMBOL.id() => {
                            out.entry(*id).or_default().push(*class);
                        }
                        _ => {}
                    },
                    Element::Sub(child) => {
                        collect_var_uses(semantic, *child, scope, out);
                    }
                    _ => {}
                }
            }
        }
        Some(Element::Op(op)) => {
            // Stop at quantifier boundaries — those introduce new scopes
            // with their own SymbolIds.
            if matches!(op, OpKind::ForAll | OpKind::Exists) {
                return;
            }
            for elem in sentence.elements[1..].iter() {
                if let Element::Sub(child) = elem {
                    collect_var_uses(semantic, *child, scope, out);
                }
            }
        }
        // Predicate-variable head `(?REL ?X ?Y)` or other shapes: nothing to do.
        _ => {}
    }
}

/// Collect every `(instance ?V C)` conjunct already present in `ant_sid`,
/// keyed by variable id.
fn collect_instance_guards(
    syntactic: &SyntacticLayer,
    ant_sid: SentenceId,
    instance_id: SymbolId,
) -> HashMap<SymbolId, HashSet<SymbolId>> {
    let mut out: HashMap<SymbolId, HashSet<SymbolId>> = HashMap::new();
    for csid in collect_conjuncts(syntactic, ant_sid) {
        let Some(s) = syntactic.sentence(csid) else {
            continue;
        };
        if s.elements.len() != 3 {
            continue;
        }
        let head_ok = matches!(s.elements.first(),
            Some(Element::Symbol(sym)) if sym.id() == instance_id);
        if !head_ok {
            continue;
        }
        let var_id = match s.elements.get(1) {
            Some(Element::Variable { id, .. }) => *id,
            _ => continue,
        };
        let class_id = match s.elements.get(2) {
            Some(Element::Symbol(sym)) => sym.id(),
            _ => continue,
        };
        out.entry(var_id).or_default().insert(class_id);
    }
    out
}

/// Among `candidates`, find one `c` that is a descendant (via the taxonomy)
/// of every other candidate.  Returns `None` when no single winner exists
/// (cross-hierarchy ambiguity — caller should skip injection).
pub(super) fn most_specific(
    semantic: &SemanticLayer,
    candidates: &[SymbolId],
    scope: Scope,
) -> Option<SymbolId> {
    candidates.iter().copied().find(|&c| {
        candidates
            .iter()
            .all(|&other| semantic.has_ancestor_scoped(c, other, scope))
    })
}
