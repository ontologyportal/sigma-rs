# sigmakee (Python)

Python bindings for sigmakee-rs: parse SUO-KIF into an AST. This is the
parsing surface only; knowledge-base loading, validation and proving will be
bound from the SDK later.

## Build

```
cd crates/python
uv venv .venv && . .venv/bin/activate
uv pip install maturin pytest
maturin develop          # editable install; re-run after Rust changes
pytest
```

`maturin build --release` produces an `abi3` wheel (Python 3.9 and newer).

## Usage

```python
import sigmakee

doc = sigmakee.parse('''
; Humans
(=> (instance ?X Human) (subclass Human Animal))
(documentation Human EnglishLanguage "A human.")
''', file="demo.kif")

doc.has_errors                    # False
len(doc.statements)               # 2
doc.comments[0].text              # 'Humans'

rule = doc.statements[0]
rule.kind                         # 'list'
rule.head.op                      # '=>'
[c.kind for c in rule.elements]   # ['operator', 'list', 'list']
rule.elements[1].elements[1].name # '?X'
rule.to_kif()                     # '(=> (instance ?X Human) (subclass Human Animal))'
rule.span.line, rule.span.col     # (3, 1)
```

Nodes are views into the parsed tree: walking `elements`, `head` and
`formula` copies nothing. `to_dict()` returns the subtree as plain data.

### Parse errors are findings

A malformed form does not stop the rest of the file from parsing:

```python
doc = sigmakee.parse("(subclass A B)\n(subclass A")
len(doc.statements)               # 1
doc.errors[0].message             # 'unbalanced parentheses'
str(doc.errors[0])                # '<string>:2:1: error: unbalanced parentheses'

sigmakee.parse("(subclass A", strict=True)   # raises sigmakee.ParseError
```

### API

| Function | Description |
|---|---|
| `parse(text, file="<string>", dialect="kif", skip_comments=False, strict=False)` | Parse text; `dialect` is `"kif"`, `"tptp"` or `"tq"` |
| `parse_file(path, dialect=None, skip_comments=False, strict=False)` | Read and parse a file; dialect inferred from the extension |
| `format_kif(text)` | Canonical layout, comments kept; raises `ParseError` on bad input |
| `fingerprint(node)` | Structural 64-bit hash (spans ignored) |
| `parse_test(name, text)` / `parse_tptp_test(name, text, remap=False)` | Parse test files into dicts |

| Class | Notable members |
|---|---|
| `ParsedDocument` | `statements`, `meta`, `comments`, `errors`, `has_errors`, `root_hashes`, `text`, `source` |
| `Node` | `kind`, `name`, `value`, `number`, `op`, `elements`, `head`, `role`, `label`, `formula`, `span`, `to_kif()`, `pretty()`, `to_dict()` |
| `Span` | `file`, `line`, `col`, `end_line`, `end_col`, `offset`, `end_offset`, `slice(text)` |
| `Diagnostic` | `severity`, `kind`, `code`, `message`, `file`, `line`, `col`, `end_line`, `end_col` |

Node `kind` is one of `list`, `symbol`, `variable`, `row_variable`, `string`,
`number`, `operator`, `annotated`. Variable names keep their sigil (`?X`,
`@ROW`). String `value` is unquoted; number `value` keeps the source text and
`number` gives the `int` or `float`. Span lines and columns are 1-based;
offsets are 0-based **byte** offsets (use `span.slice(text)` to slice).
`Node` equality and hashing are structural and ignore spans.
