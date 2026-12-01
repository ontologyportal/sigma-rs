import pytest

import sigmakee

RULE = """
; Humans
(=> (and (instance ?X Human) (age ?X 30))
    (exists (?Y) (parent ?Y ?X)))
(documentation Human EnglishLanguage "A human.")
"""


def test_parse_statements():
    doc = sigmakee.parse(RULE, file="demo.kif")
    assert doc.source == "demo.kif"
    assert doc.text == RULE
    assert not doc.has_errors
    assert doc.errors == []
    assert len(doc.statements) == 2
    assert len(doc.root_hashes) == 2


def test_walk_tree():
    rule = sigmakee.parse(RULE).statements[0]
    assert rule.kind == "list"
    assert rule.head.kind == "operator"
    assert rule.head.op == "=>"
    kinds = [c.kind for c in rule.elements]
    assert kinds == ["operator", "list", "list"]

    inst = rule.elements[1].elements[1]
    assert [c.name for c in inst.elements] == ["instance", "?X", "Human"]
    assert [c.kind for c in inst.elements] == ["symbol", "variable", "symbol"]


def test_leaf_values():
    doc = sigmakee.parse(RULE)
    age = doc.statements[0].elements[1].elements[2]
    num = age.elements[2]
    assert num.kind == "number"
    assert num.value == "30"
    assert num.number == 30 and isinstance(num.number, int)

    doc_stmt = doc.statements[1]
    text = doc_stmt.elements[3]
    assert text.kind == "string"
    assert text.value == "A human."
    assert text.to_kif() == '"A human."'
    assert text.number is None and text.name is None


def test_float_and_row_variable():
    n = sigmakee.parse("(f 1.5 @ROW)").statements[0]
    assert n.elements[1].number == 1.5
    assert n.elements[2].kind == "row_variable"
    assert n.elements[2].name == "@ROW"


def test_to_kif_and_pretty_round_trip():
    n = sigmakee.parse("(subclass   Human\n   Animal)").statements[0]
    assert n.to_kif() == "(subclass Human Animal)"
    assert str(n) == n.to_kif()
    assert sigmakee.parse(n.pretty()).statements[0] == n


def test_spans():
    src = "\n(subclass Human Animal)"
    n = sigmakee.parse(src, file="s.kif").statements[0]
    assert (n.span.file, n.span.line, n.span.col) == ("s.kif", 2, 1)
    assert n.span.slice(src) == "(subclass Human Animal)"
    assert n.elements[1].span.slice(src) == "Human"
    assert n.span == sigmakee.parse(src, file="s.kif").statements[0].span


def test_span_offsets_are_bytes():
    src = '(documentation Cafe EnglishLanguage "caf\u00e9") (subclass A B)'
    second = sigmakee.parse(src).statements[1]
    assert second.span.offset == len(src[: src.index("(subclass")].encode())
    assert second.span.slice(src) == "(subclass A B)"


def test_errors_are_findings_not_exceptions():
    doc = sigmakee.parse("(subclass Human Animal)\n(subclass Human", file="bad.kif")
    assert doc.has_errors
    assert len(doc.statements) == 1
    d = doc.errors[0]
    assert d.severity == "error"
    assert d.code == "kif/unbalanced-parens"
    assert d.file == "bad.kif"
    assert "bad.kif" in str(d)


def test_strict_raises_with_diagnostics():
    with pytest.raises(sigmakee.ParseError) as info:
        sigmakee.parse("(subclass Human", strict=True)
    assert isinstance(info.value, sigmakee.SigmaError)
    assert info.value.diagnostics[0].code == "kif/unbalanced-parens"


def test_comments_side_list():
    doc = sigmakee.parse(RULE)
    assert [c.text for c in doc.comments] == ["Humans"]
    assert doc.comments[0].span.line == 2
    assert sigmakee.parse(RULE, skip_comments=True).comments == []


def test_empty_document():
    doc = sigmakee.parse("")
    assert doc.statements == [] and not doc.has_errors


def test_equality_and_hash_ignore_spans():
    a = sigmakee.parse("(subclass Human Animal)").statements[0]
    b = sigmakee.parse("\n\n  (subclass  Human   Animal)").statements[0]
    c = sigmakee.parse("(subclass Human Mammal)").statements[0]
    assert a == b and hash(a) == hash(b)
    assert a != c
    assert len({a, b, c}) == 2
    assert sigmakee.fingerprint(a) == sigmakee.fingerprint(b)
    assert sigmakee.fingerprint(a) in sigmakee.parse("(subclass Human Animal)").root_hashes


def test_to_dict_is_plain_data():
    d = sigmakee.parse("(subclass A B)").statements[0].to_dict()
    assert set(d) == {"List"}
    first = d["List"]["elements"][0]
    assert first["Symbol"]["name"] == "subclass"
    assert d["List"]["span"]["line"] == 1


def test_pattern_matching():
    def heads(n):
        match n:
            case sigmakee.Node(kind="list", elements=[sigmakee.Node(kind="symbol", name="instance"), x, _]):
                return [x.name]
            case sigmakee.Node(kind="list"):
                return [h for c in n.elements for h in heads(c)]
            case _:
                return []

    doc = sigmakee.parse("(and (instance ?X A) (instance ?Y B))")
    assert heads(doc.statements[0]) == ["?X", "?Y"]


def test_repr_is_bounded():
    n = sigmakee.parse("(f " + "a " * 100 + ")").statements[0]
    assert repr(n).startswith('Node(kind="list"')
    assert len(repr(n)) < 120


def test_tq_dialect():
    doc = sigmakee.parse("(note \"n\")\n(query (p a))\n(answer yes)", dialect="tq")
    assert not doc.has_errors
    stmt = next(s for s in doc.statements if s.kind == "annotated")
    assert stmt.role == "conjecture"
    assert stmt.formula.to_kif() == "(p a)"
    assert stmt.label is None or isinstance(stmt.label, str)
    assert any(m.key == "note" for m in doc.meta)
    assert sigmakee.fingerprint(stmt) == sigmakee.fingerprint(stmt.formula)


def test_tptp_dialect():
    doc = sigmakee.parse("fof(a1, axiom, p(a)).", dialect="tptp")
    assert not doc.has_errors
    assert doc.statements[0].role == "axiom"
    assert doc.statements[0].label == "a1"


def test_unknown_dialect():
    with pytest.raises(ValueError):
        sigmakee.parse("(a b)", dialect="owl")


def test_parse_file(tmp_path):
    p = tmp_path / "t.kif"
    p.write_text("(subclass A B)\n")
    doc = sigmakee.parse_file(p)
    assert doc.source == str(p)
    assert doc.statements[0].to_kif() == "(subclass A B)"
    with pytest.raises(FileNotFoundError):
        sigmakee.parse_file(tmp_path / "missing.kif")


def test_parse_file_infers_dialect(tmp_path):
    p = tmp_path / "p.tptp"
    p.write_text("fof(a1, axiom, p(a)).\n")
    assert sigmakee.parse_file(p).statements[0].role == "axiom"


def test_format_kif():
    out = sigmakee.format_kif("; c\n(=> (p ?X)\n(q ?X))")
    assert "; c" in out
    assert sigmakee.parse(out).statements[0] == sigmakee.parse("(=> (p ?X) (q ?X))").statements[0]
    with pytest.raises(sigmakee.ParseError):
        sigmakee.format_kif("(unbalanced")


def test_parse_test_files():
    case = sigmakee.parse_test("t.kif.tq", "(note \"n\")\n(query (p a))\n(answer yes)")
    assert case["queryKif"] == "(p a)"
    with pytest.raises(sigmakee.SigmaError):
        sigmakee.parse_test("bad.kif.tq", "(query")


def test_nodes_outlive_the_document():
    stmts = sigmakee.parse("(a (b c))").statements
    inner = stmts[0].elements[1]
    del stmts
    assert inner.to_kif() == "(b c)"
