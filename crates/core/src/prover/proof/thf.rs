// crates/core/src/prover/proof/thf.rs
//
// THF proof steps, read back for the SUO-KIF proof view.
//
// The TPTP parser rejects `thf` statements, so a THF refutation (THA-Vampire,
// `--lang thf`) used to reach the proof machinery as nothing but its
// first-order residue -- the AVATAR `cnf(..., sat_conversion)` steps.  This
// module reads the `thf(...)` steps itself:
//
//   * each step's annotation (role, `inference(...)` parents, the
//     `file(..., kb_<sid>)` source name) is parsed by the ordinary TPTP
//     grammar, by handing it a `fof(name, role, $true, <annotation>)` stand-in;
//   * the formula is parsed by a small THF reader here and, where it is
//     first-order -- application with a constant head, boolean equations,
//     first-order binders -- rewritten as the TFF text the rest of the proof
//     pipeline (SUO-KIF rendering, IR lowering, answer extraction) already
//     reads.  A genuinely higher-order step (a lambda, a variable applied to
//     arguments, a `$o`-typed binder) keeps its THF text, which the SUO-KIF
//     view shows as unparseable instead of dropping the step.
//
// String-only (no I/O), so it compiles everywhere `vampire_proof` does.

use std::collections::HashMap;

use super::tstp::ProofStep;
use crate::parse::szs::parse_szs;

/// The proof steps of a transcript whose proof block contains `thf(...)`
/// steps, in document order; `None` when it has none (the ordinary TPTP path
/// then applies).  Type declarations are not steps and are left out.
pub(crate) fn thf_proof_steps(transcript: &str) -> Option<Vec<ProofStep>> {
    let block = proof_block(transcript)?;
    let statements = split_statements(block);
    if !statements.iter().any(|s| s.starts_with("thf(")) {
        return None;
    }

    let mut result_types: HashMap<String, String> = HashMap::new();
    let mut formulas: HashMap<String, String> = HashMap::new();
    let mut stand_in = String::from("% SZS output start Proof\n");
    for stmt in &statements {
        let Some(inner) = stmt.strip_prefix("thf(").and_then(|s| s.strip_suffix(").")) else {
            stand_in.push_str(stmt);
            stand_in.push('\n');
            continue;
        };
        let fields = split_top_level(inner, ',');
        if fields.len() < 3 {
            continue;
        }
        let name = fields[0].trim();
        let role = fields[1].trim();
        let formula = fields[2].trim();
        if role == "type" {
            if let Some((sym, ty)) = formula.split_once(':') {
                result_types.insert(sym.trim().to_string(), result_type(ty));
            }
            continue;
        }
        formulas.insert(name.to_string(), formula.to_string());
        stand_in.push_str(&format!("fof({name}, {role}, $true"));
        if fields.len() > 3 {
            stand_in.push_str(", ");
            stand_in.push_str(&fields[3..].join(","));
        }
        stand_in.push_str(").\n");
    }
    stand_in.push_str("% SZS output end Proof\n");

    let (doc, _errors) = parse_szs(&stand_in, "vampire");
    let mut steps = crate::prover::vampire_proof::docitems_to_proof_steps(&doc);
    for step in &mut steps {
        if let Some(thf) = formulas.get(&step.id) {
            step.formula =
                thf_to_tff(thf, &result_types).unwrap_or_else(|| strip_parens(thf).to_string());
        }
    }
    Some(steps)
}

/// Rewrite one THF formula as first-order TFF text, or `None` when it is
/// genuinely higher-order.  `result_types` maps each declared symbol to the
/// type it returns once fully applied (`$o` for a predicate).
pub(crate) fn thf_to_tff(thf: &str, result_types: &HashMap<String, String>) -> Option<String> {
    let tokens = tokenize(thf)?;
    let mut p = Reader { tokens, pos: 0 };
    let term = p.formula()?;
    if p.pos != p.tokens.len() {
        return None;
    }
    Render { result_types }.formula(&term)
}

// -- Transcript scanning --------------------------------------------------------

/// The text between the `SZS output start` and `SZS output end` lines.
fn proof_block(raw: &str) -> Option<&str> {
    let start = raw.find("SZS output start")?;
    let end = raw.find("SZS output end")?;
    if end <= start {
        return None;
    }
    let body = raw[start..].find('\n').map(|nl| start + nl + 1)?;
    Some(&raw[body.min(end)..end])
}

/// Split a proof block into its statements (`lang(...).`), each with its
/// whitespace squashed.  `%` comment lines and banner text between
/// statements are skipped.
fn split_statements(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut chars = block.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            current.push(c);
            if c == '\\' {
                if let Some(n) = chars.next() {
                    current.push(n);
                }
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '%' if depth == 0 => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        break;
                    }
                }
                current.clear();
            }
            '\'' | '"' => {
                quote = Some(c);
                current.push(c);
            }
            '(' | '[' => {
                depth += 1;
                current.push(c);
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            '.' if depth == 0 => {
                current.push(c);
                let stmt = squash(&current);
                if stmt.ends_with(").") {
                    out.push(stmt);
                }
                current.clear();
            }
            _ => current.push(c),
        }
    }
    out
}

/// Split `s` at every `sep` outside brackets and quotes.
fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for c in s.chars() {
        if let Some(q) = quote {
            current.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if c == sep && depth == 0 => {
                out.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    out.push(current);
    out
}

/// Collapse every run of whitespace to one space, outside quotes too (THF
/// proof text quotes only names and file paths).
fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The type a symbol of THF type `ty` returns once fully applied: the last
/// top-level component of an arrow type, or the type itself.
fn result_type(ty: &str) -> String {
    let ty = ty.trim();
    let parts = split_arrows(ty);
    let last = parts.last().map(String::as_str).unwrap_or(ty).trim();
    strip_parens(last).to_string()
}

/// Split a THF type at its top-level `>` arrows.
fn split_arrows(ty: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    for c in ty.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '>' if depth == 0 => {
                out.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    out.push(current);
    out
}

fn strip_parens(mut s: &str) -> &str {
    while s.starts_with('(') && s.ends_with(')') && balanced(&s[1..s.len() - 1]) {
        s = s[1..s.len() - 1].trim();
    }
    s
}

fn balanced(s: &str) -> bool {
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

// -- THF formulas -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Open,
    Close,
    OpenBracket,
    CloseBracket,
    Comma,
    Colon,
    Apply,
    Not,
    /// A binary connective or (in)equality: `|`, `&`, `=>`, `<=`, `<=>`,
    /// `<~>`, `~|`, `~&`, `=`, `!=`.
    Infix(&'static str),
    /// A binder: `!`, `?`, `^`, or a higher-order one (`!!`, `??`, ...).
    Binder(&'static str),
    Arrow,
    /// A name, variable, number, `$`-word, or quoted name.
    Word(String),
}

fn tokenize(s: &str) -> Option<Vec<Tok>> {
    const SYMBOLS: [(&str, Tok); 21] = [
        ("<~>", Tok::Infix("<~>")),
        ("<=>", Tok::Infix("<=>")),
        ("=>", Tok::Infix("=>")),
        ("<=", Tok::Infix("<=")),
        ("~|", Tok::Infix("~|")),
        ("~&", Tok::Infix("~&")),
        ("!=", Tok::Infix("!=")),
        ("!!", Tok::Binder("!!")),
        ("??", Tok::Binder("??")),
        ("@+", Tok::Binder("@+")),
        ("@-", Tok::Binder("@-")),
        ("!>", Tok::Binder("!>")),
        ("?*", Tok::Binder("?*")),
        ("|", Tok::Infix("|")),
        ("&", Tok::Infix("&")),
        ("=", Tok::Infix("=")),
        ("!", Tok::Binder("!")),
        ("?", Tok::Binder("?")),
        ("^", Tok::Binder("^")),
        ("~", Tok::Not),
        ("@", Tok::Apply),
    ];
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    'scan: while i < b.len() {
        let c = b[i] as char;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let single = match c {
            '(' => Some(Tok::Open),
            ')' => Some(Tok::Close),
            '[' => Some(Tok::OpenBracket),
            ']' => Some(Tok::CloseBracket),
            ',' => Some(Tok::Comma),
            ':' => Some(Tok::Colon),
            '>' => Some(Tok::Arrow),
            _ => None,
        };
        if let Some(t) = single {
            out.push(t);
            i += 1;
            continue;
        }
        for (sym, tok) in SYMBOLS.iter() {
            if s[i..].starts_with(sym) {
                out.push(tok.clone());
                i += sym.len();
                continue 'scan;
            }
        }
        if c == '\'' || c == '"' {
            let mut j = i + 1;
            while j < b.len() && b[j] as char != c {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            if j >= b.len() {
                return None;
            }
            out.push(Tok::Word(s[i..=j].to_string()));
            i = j + 1;
            continue;
        }
        let word_char =
            |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '.' | '/');
        let numeric_sign =
            (c == '-' || c == '+') && b.get(i + 1).is_some_and(|n| (*n as char).is_ascii_digit());
        if word_char(c) || numeric_sign {
            let mut j = i + 1;
            while j < b.len() && word_char(b[j] as char) {
                j += 1;
            }
            out.push(Tok::Word(s[i..j].to_string()));
            i = j;
            continue;
        }
        return None;
    }
    Some(out)
}

#[derive(Debug, Clone)]
enum Thf {
    Var(String),
    Const(String),
    App(Box<Thf>, Vec<Thf>),
    Not(Box<Thf>),
    Infix(&'static str, Box<Thf>, Box<Thf>),
    Binder(&'static str, Vec<(String, String)>, Box<Thf>),
}

struct Reader {
    tokens: Vec<Tok>,
    pos: usize,
}

impl Reader {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.tokens.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn expect(&mut self, tok: &Tok) -> Option<()> {
        (self.next()? == *tok).then_some(())
    }

    /// `unit (connective unit)*`, left-associated.
    fn formula(&mut self) -> Option<Thf> {
        let mut lhs = self.equation()?;
        while let Some(Tok::Infix(op)) = self.peek() {
            let op = *op;
            if matches!(op, "=" | "!=") {
                break;
            }
            self.pos += 1;
            let rhs = self.equation()?;
            lhs = Thf::Infix(op, Box::new(lhs), Box::new(rhs));
        }
        Some(lhs)
    }

    /// `application (('=' | '!=') application)?`.
    fn equation(&mut self) -> Option<Thf> {
        let lhs = self.application()?;
        if let Some(Tok::Infix(op @ ("=" | "!="))) = self.peek() {
            let op = *op;
            self.pos += 1;
            let rhs = self.application()?;
            return Some(Thf::Infix(op, Box::new(lhs), Box::new(rhs)));
        }
        Some(lhs)
    }

    /// `unary ('@' unary)*`, flattened to one head and its arguments.
    fn application(&mut self) -> Option<Thf> {
        let head = self.unary()?;
        let mut args = Vec::new();
        while self.peek() == Some(&Tok::Apply) {
            self.pos += 1;
            args.push(self.unary()?);
        }
        if args.is_empty() {
            return Some(head);
        }
        Some(match head {
            Thf::App(h, mut inner) => {
                inner.extend(args);
                Thf::App(h, inner)
            }
            h => Thf::App(Box::new(h), args),
        })
    }

    fn unary(&mut self) -> Option<Thf> {
        match self.next()? {
            Tok::Not => Some(Thf::Not(Box::new(self.unary()?))),
            Tok::Binder(q) => {
                self.expect(&Tok::OpenBracket)?;
                let mut vars = Vec::new();
                loop {
                    let Tok::Word(v) = self.next()? else {
                        return None;
                    };
                    let ty = if self.peek() == Some(&Tok::Colon) {
                        self.pos += 1;
                        self.binder_type()?
                    } else {
                        "$i".to_string()
                    };
                    vars.push((v, ty));
                    match self.next()? {
                        Tok::Comma => continue,
                        Tok::CloseBracket => break,
                        _ => return None,
                    }
                }
                self.expect(&Tok::Colon)?;
                Some(Thf::Binder(q, vars, Box::new(self.equation()?)))
            }
            Tok::Open => {
                let f = self.formula()?;
                self.expect(&Tok::Close)?;
                Some(f)
            }
            Tok::Word(w) if w.starts_with(|c: char| c.is_ascii_uppercase()) => Some(Thf::Var(w)),
            // Vampire prints some interpreted functions first-order style
            // inside THF: `$to_real(225/2)`.
            Tok::Word(w) if self.peek() == Some(&Tok::Open) => {
                self.pos += 1;
                let mut args = vec![self.formula()?];
                while self.peek() == Some(&Tok::Comma) {
                    self.pos += 1;
                    args.push(self.formula()?);
                }
                self.expect(&Tok::Close)?;
                Some(Thf::App(Box::new(Thf::Const(w)), args))
            }
            Tok::Word(w) => Some(Thf::Const(w)),
            _ => None,
        }
    }

    /// A binder's type, up to the `,` or `]` that ends it, as text.
    fn binder_type(&mut self) -> Option<String> {
        let mut depth = 0usize;
        let mut text = String::new();
        loop {
            match self.peek()? {
                Tok::Comma | Tok::CloseBracket if depth == 0 => return Some(text),
                Tok::Open => {
                    depth += 1;
                    text.push('(');
                }
                Tok::Close => {
                    depth = depth.checked_sub(1)?;
                    text.push(')');
                }
                Tok::Arrow => text.push_str(" > "),
                Tok::Word(w) => text.push_str(w),
                _ => return None,
            }
            self.pos += 1;
        }
    }
}

/// Vampire's internal higher-order combinators, which have no first-order
/// reading.
const COMBINATORS: [&str; 9] = [
    "vAND", "vOR", "vNOT", "vIMP", "vIFF", "vXOR", "vPI", "vSIGMA", "vEQUALS",
];

struct Render<'a> {
    result_types: &'a HashMap<String, String>,
}

impl Render<'_> {
    /// Whether `t` denotes a truth value.
    fn is_bool(&self, t: &Thf) -> bool {
        match t {
            Thf::Not(_) | Thf::Infix(..) | Thf::Binder(..) => true,
            Thf::Const(c) if c == "$true" || c == "$false" => true,
            Thf::Const(c) => self.returns_bool(c),
            Thf::App(head, _) => matches!(&**head, Thf::Const(c) if self.returns_bool(c)),
            Thf::Var(_) => false,
        }
    }

    fn returns_bool(&self, c: &str) -> bool {
        matches!(
            c,
            "$less" | "$lesseq" | "$greater" | "$greatereq" | "$is_int" | "$is_rat"
        ) || self.result_types.get(c).is_some_and(|t| t == "$o")
            || c.starts_with("spl")
    }

    fn formula(&self, t: &Thf) -> Option<String> {
        match t {
            Thf::Not(x) => Some(format!("~ ({})", self.formula(x)?)),
            Thf::Infix(op @ ("=" | "!="), a, b) => self.equation(op, a, b),
            Thf::Infix(op, a, b) => {
                Some(format!("({} {op} {})", self.formula(a)?, self.formula(b)?))
            }
            Thf::Binder(q @ ("!" | "?"), vars, body) => {
                let mut binders = Vec::new();
                for (v, ty) in vars {
                    if ty.contains('>') || ty == "$o" || ty.starts_with('(') {
                        return None;
                    }
                    binders.push(if ty == "$i" {
                        v.clone()
                    } else {
                        format!("{v}: {ty}")
                    });
                }
                Some(format!(
                    "{q} [{}] : ({})",
                    binders.join(", "),
                    self.formula(body)?
                ))
            }
            Thf::Binder(..) | Thf::Var(_) => None,
            Thf::Const(c) if c.starts_with(['\'', '"']) => None,
            Thf::Const(c) if c.starts_with(|ch: char| ch.is_ascii_digit() || ch == '-') => None,
            Thf::Const(c) => Some(c.clone()),
            Thf::App(..) => self.term(t),
        }
    }

    /// `a = b` / `a != b`: an equation with a truth constant on one side is
    /// that side's literal; between two truth values it is `<=>`; otherwise
    /// it is first-order equality.
    fn equation(&self, op: &str, a: &Thf, b: &Thf) -> Option<String> {
        let truth = |t: &Thf| match t {
            Thf::Const(c) if c == "$true" => Some(true),
            Thf::Const(c) if c == "$false" => Some(false),
            _ => None,
        };
        let positive = op == "=";
        let literal = |polarity: bool, f: &Thf| -> Option<String> {
            let f = self.formula(f)?;
            Some(if polarity { f } else { format!("~ ({f})") })
        };
        if let Some(v) = truth(a) {
            return literal(v == positive, b);
        }
        if let Some(v) = truth(b) {
            return literal(v == positive, a);
        }
        if self.is_bool(a) || self.is_bool(b) {
            let iff = format!("({} <=> {})", self.formula(a)?, self.formula(b)?);
            return Some(if positive { iff } else { format!("~ {iff}") });
        }
        Some(format!("({} {op} {})", self.term(a)?, self.term(b)?))
    }

    fn term(&self, t: &Thf) -> Option<String> {
        match t {
            Thf::Var(v) => Some(v.clone()),
            Thf::Const(c) if c == "$true" || c == "$false" => None,
            Thf::Const(c) if COMBINATORS.contains(&c.as_str()) => None,
            Thf::Const(c) => Some(c.clone()),
            Thf::App(head, args) => {
                let Thf::Const(h) = &**head else {
                    return None;
                };
                if COMBINATORS.contains(&h.as_str()) || h.starts_with(['\'', '"']) {
                    return None;
                }
                let args = args
                    .iter()
                    .map(|a| self.term(a))
                    .collect::<Option<Vec<_>>>()?;
                Some(format!("{h}({})", args.join(",")))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prover::proof::formula_to_kif;

    fn kif(thf: &str) -> Option<String> {
        let types: HashMap<String, String> = [
            ("s__agent", "$o"),
            ("s__believes", "$o"),
            ("s__instance__0RePred", "$o"),
            ("s__WhereFn", "$i"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        thf_to_tff(thf, &types).map(|tff| formula_to_kif(&tff))
    }

    #[test]
    fn an_application_with_a_constant_head_is_a_first_order_atom() {
        assert_eq!(
            kif("( s__agent @ s__Knock1 @ s__Jane)").as_deref(),
            Some("(agent Knock1 Jane)")
        );
    }

    #[test]
    fn an_equation_with_a_truth_constant_is_a_literal() {
        assert_eq!(
            kif("( $true != (s__agent @ s__Knock1 @ s__She1))").as_deref(),
            Some("(not (agent Knock1 She1))")
        );
        assert_eq!(
            kif("((s__agent @ s__K @ X0) = $false)").as_deref(),
            Some("(not (agent K ?X0))")
        );
    }

    #[test]
    fn an_equation_between_individuals_stays_equality() {
        assert_eq!(
            kif("( (s__She1 = s__Jane) | (s__She1 = s__Susan))").as_deref(),
            Some("(or (equal She1 Jane) (equal She1 Susan))")
        );
    }

    #[test]
    fn an_equation_between_truth_values_is_a_biconditional() {
        assert_eq!(
            kif("((s__agent @ s__K @ s__J) = (s__agent @ s__K @ s__S))").as_deref(),
            Some("(<=> (agent K J) (agent K S))")
        );
    }

    #[test]
    fn typed_first_order_binders_and_arithmetic_carry_over() {
        assert_eq!(
            kif("! [X0: $int] : ($less @ X0 @ ($sum @ X0 @ 1))").as_deref(),
            Some("($less ?X0 ($sum ?X0 1))")
        );
    }

    #[test]
    fn a_first_order_style_application_inside_thf_is_read() {
        assert_eq!(
            kif("($greater @ X3 @ $to_real(225/2))").as_deref(),
            Some("($greater ?X3 ($to_real 225/2))")
        );
    }

    #[test]
    fn a_proposition_may_be_an_argument() {
        assert_eq!(
            kif("(s__believes @ s__John @ (s__agent @ s__K @ s__J))").as_deref(),
            Some("(believes John (agent K J))")
        );
    }

    #[test]
    fn higher_order_formulas_have_no_first_order_reading() {
        assert_eq!(kif("(^ [X0: $i] : (s__agent @ X0 @ s__J))"), None);
        assert_eq!(kif("! [X0: $i > $o] : (X0 @ s__J)"), None);
        assert_eq!(kif("(X0 @ s__J)"), None);
        assert_eq!(kif("(vPI @ $i @ s__p)"), None);
    }

    #[test]
    fn result_types_read_the_end_of_an_arrow() {
        assert_eq!(result_type("$o > $i > $o"), "$o");
        assert_eq!(result_type("($i > $o) > $i"), "$i");
        assert_eq!(result_type("$i"), "$i");
    }

    const TRANSCRIPT: &str = "\
% SZS status Theorem for wsc
% SZS output start Proof for wsc
thf(func_def_0, type, s__Jane: $i).
thf(func_def_4, type, s__agent: $i > $i > $o).
thf(f2,axiom,(
  s__agent @ s__Knock1 @ s__Jane),
  file('/dev/stdin','kb_5358743751277792702')).
thf(f20,negated_conjecture,(
  ~(s__agent @ s__Knock1 @ s__Jane)),
  inference(negated_conjecture,[],[f19])).
thf(f21,plain,(
  $false),
  inference(subsumption_resolution,[],[f20,f2])).
cnf(s1, plain, (spl3_1 | spl3_2), inference(sat_conversion,[],[f21])).
% SZS output end Proof for wsc
";

    #[test]
    fn thf_steps_keep_their_roles_parents_and_source_names() {
        let steps = thf_proof_steps(TRANSCRIPT).expect("a THF proof");
        let ids: Vec<&str> = steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["f2", "f20", "f21", "s1"]);
        assert_eq!(steps[0].role, "axiom");
        assert_eq!(steps[0].formula, "s__agent(s__Knock1,s__Jane)");
        assert_eq!(
            steps[0].source_name.as_deref(),
            Some("kb_5358743751277792702")
        );
        assert_eq!(steps[1].role, "negated_conjecture");
        assert_eq!(steps[1].formula, "~ (s__agent(s__Knock1,s__Jane))");
        assert_eq!(steps[2].parents, ["f20", "f2"]);
        assert_eq!(steps[2].rule.as_deref(), Some("subsumption_resolution"));
        assert_eq!(steps[3].rule.as_deref(), Some("sat_conversion"));
    }

    #[test]
    fn a_higher_order_step_keeps_its_thf_text() {
        let transcript = TRANSCRIPT.replace(
            "~(s__agent @ s__Knock1 @ s__Jane)",
            "~(^[X0: $i] : (s__agent @ X0 @ s__Jane) @ s__Knock1)",
        );
        let steps = thf_proof_steps(&transcript).expect("a THF proof");
        assert_eq!(
            steps[1].formula,
            "~(^[X0: $i] : (s__agent @ X0 @ s__Jane) @ s__Knock1)"
        );
        // ... and the SUO-KIF view shows it rather than dropping the step.
        let kif = crate::prover::proof::proof_steps_to_kif(
            &crate::prover::tptp_proof::kif_proof_inputs(&steps),
        );
        assert_eq!(kif.len(), steps.len());
    }

    #[test]
    fn a_thf_refutation_gets_a_suo_kif_proof() {
        use crate::parse::kif::dis::AstKif;
        use crate::prover::result::{ProverMode, ProverStatus};
        let result = crate::prover::vampire_proof::result_from_transcript(
            TRANSCRIPT,
            "",
            ProverMode::Prove,
            std::time::Duration::ZERO,
        );
        assert!(matches!(result.status, ProverStatus::Proved));
        let kif: Vec<String> = result.proof_kif.iter().map(|s| s.formula.flat()).collect();
        assert_eq!(
            kif,
            [
                "(agent Knock1 Jane)",
                "(not (agent Knock1 Jane))",
                "False",
                "(or spl3_1 spl3_2)"
            ]
        );
        assert_eq!(result.proof_kif[1].rule, "negated_conjecture");
        assert_eq!(result.proof_kif[2].premises, [1, 0]);
        assert!(result.proof_kif[0].source_sid.is_some());
    }

    #[test]
    fn a_first_order_proof_is_left_to_the_tptp_path() {
        let fof =
            "% SZS output start Proof\nfof(f1,axiom,p,file('a',kb_1)).\n% SZS output end Proof\n";
        assert!(thf_proof_steps(fof).is_none());
    }
}
