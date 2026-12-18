"""A job's `if:` expression, read the way the runner reads it.

Two guard suites ask the same question of a job condition. The schedule gate
(`test_ci_schedule_skip`) needs `!cancelled() && <gate clause>` to hold
whatever else the condition says; the release trains
(`test_release_publish_gates`) need a job that runs past a failed need to
demand `success` of its gate by name. Both are answered by the same reading:
the condition is a conjunction of top-level `&&` terms, or it is refused.

A top-level `||` is refused outright: `a && b || c` binds as `(a && b) || c`,
and `c` alone then runs the job. Each suite used to answer this with its own
character scan, blind to string literals: `'('` and `')'` inside a quoted
string moved its depth, so a top-level `||` could hide between two literals
and a well-formed group could be refused. Here a literal is one token, with
`''` as the escaped quote, and anything this reader cannot vouch for -- an
unterminated literal, an unbalanced parenthesis, text mixed with `${{ }}` or a
`}}` that closes the expression early -- raises `ConditionError` rather than
being guessed at.

It reads what the runner reads: function names and string comparisons ignore
case (`Always()` is `always()`, `'SUCCESS'` is `'success'`), and spacing is
free (`a=='b'`, `! cancelled()`). Terms come back in one canonical spelling so
the suites can compare them as text.

Every workflow suite reads its YAML through `load_yaml`, which refuses a
duplicate key: PyYAML keeps the last of two `if:` keys, while the runner
refuses the file, so a suite reading the last one would pin a workflow that
never runs.
"""

from __future__ import annotations

import re

import yaml

# A string literal (`''` escapes a quote), an operator, a parenthesis, or a run
# of anything else. A lone `&`, `|` or `'` matches nothing and is refused.
TOKEN = re.compile(r"'(?:[^']|'')*'|&&|\|\||[()]|[^'()&|]+")
DEPTH = {"(": 1, ")": -1}
# The tail of a token that calls a status function when a `(` follows it.
STATUS_NAME = re.compile(r"(?:^|[^\w.-])(?:always|cancelled|failure|success)$", re.IGNORECASE)
# Either operand order; the runner compares strings ignoring case.
SUCCESS_DEMAND = re.compile(
    r"needs\.(?P<need>[A-Za-z0-9_-]+)\.result == 'success'"
    r"|'success' == needs\.(?P<needr>[A-Za-z0-9_-]+)\.result",
    re.IGNORECASE,
)
COMPARISON = re.compile(r"\s*(==|!=|<=|>=|<|>)\s*")
NEGATION = re.compile(r"!\s+")


class _StrictLoader(yaml.SafeLoader):
    """`yaml.SafeLoader` that refuses a mapping holding the same key twice, or
    two keys that differ only in case: an action input is one input whatever
    its case (the runner hands it over as `INPUT_<NAME>`), so a suite would
    read one and the runner the other. No workflow here needs both."""


def _unique_mapping(loader: _StrictLoader, node: yaml.MappingNode) -> dict:
    loader.flatten_mapping(node)
    seen: "dict[object, object]" = {}
    for key_node, _ in node.value:
        key = loader.construct_object(key_node, deep=True)
        folded = key.lower() if isinstance(key, str) else key
        if folded in seen:
            problem = f"duplicate key {key!r}" if seen[folded] == key else f"keys {seen[folded]!r} and {key!r} differ only in case"
            raise yaml.constructor.ConstructorError("while reading a mapping", node.start_mark, problem, key_node.start_mark)
        seen[folded] = key
    return loader.construct_mapping(node, deep=True)


_StrictLoader.add_constructor(yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, _unique_mapping)


def load_yaml(text: str) -> object:
    """The document, as `yaml.safe_load` reads it, unless a mapping repeats a key."""
    return yaml.load(text, Loader=_StrictLoader)  # noqa: S506 -- a SafeLoader subclass


class ConditionError(ValueError):
    """The expression is not a conjunction this reader can vouch for."""


def unwrap(expression: str) -> str:
    """The expression inside `${{ }}`; a bare `if:` is an expression already."""
    text = expression.strip()
    if text.startswith("${{") and text.endswith("}}"):
        text = text[3:-2]
    return text


def canonical(chunk: str) -> str:
    """A run outside any literal, in one spelling: single spaces, `a == b`, `!x`."""
    spaced = COMPARISON.sub(r" \1 ", " ".join(chunk.split()))
    return NEGATION.sub("!", spaced).strip()


def tokens(expression: str) -> "list[str]":
    """The expression's tokens, each literal whole, other runs space-normalized."""
    text, found, position = unwrap(expression), [], 0
    while position < len(text):
        match = TOKEN.match(text, position)
        if match is None:
            raise ConditionError(f"cannot read the expression from {text[position:]!r}")
        position = match.end()
        found.append(_token(match.group(), expression))
    return [token for token in found if token]


def _token(token: str, expression: str) -> str:
    if token.startswith("'"):
        return token
    if "${{" in token or "}}" in token:
        raise ConditionError(f"text mixed with `${{{{ }}}}`, always truthy: {expression!r}")
    return canonical(token)


def split_top_level(found: "list[str]", operator: str) -> "list[list[str]]":
    """`found` cut at each `operator` outside every parenthesis."""
    parts: "list[list[str]]" = [[]]
    depth = 0
    for token in found:
        depth += DEPTH.get(token, 0)
        if depth < 0:
            raise ConditionError("a `)` closes nothing")
        if token == operator and depth == 0:
            parts.append([])
        else:
            parts[-1].append(token)
    if depth:
        raise ConditionError("a `(` is never closed")
    return parts


def inner_group(part: "list[str]") -> "list[str] | None":
    """The tokens inside `part` when one pair of parentheses encloses all of it."""
    if len(part) < 2 or part[0] != "(" or part[-1] != ")":
        return None
    depth = 0
    for token in part[:-1]:
        depth += DEPTH.get(token, 0)
        if depth == 0:
            return None
    return part[1:-1]


def render(part: "list[str]") -> str:
    text = ""
    for token in part:
        tight = not text or text.endswith("(") or token in DEPTH
        text += token if tight else f" {token}"
    return text


def conjuncts(expression: str) -> "list[str]":
    """The top-level `&&` terms; a group that is itself a conjunction is opened.

    Raises `ConditionError` for a top-level `||` and for anything unreadable.
    """
    return _conjuncts(tokens(expression))


def _conjuncts(found: "list[str]") -> "list[str]":
    if len(split_top_level(found, "||")) > 1:
        raise ConditionError("a top-level `||` runs the job on its right-hand side alone")
    terms: "list[str]" = []
    for part in split_top_level(found, "&&"):
        terms.extend(_term(part))
    return terms


def _term(part: "list[str]") -> "list[str]":
    if not part:
        raise ConditionError("an `&&` with nothing on one side")
    inner = inner_group(part)
    if inner is not None and len(split_top_level(inner, "||")) == 1:
        return _conjuncts(inner)
    return [render(part)]


def uses_status_function(expression: str) -> bool:
    """Whether the expression calls `always`, `cancelled`, `failure` or `success`.

    Without one the runner adds `success()`: a failed need skips the job. A
    name inside a string literal calls nothing.
    """
    found = tokens(expression)
    return any(
        not token.startswith("'") and STATUS_NAME.search(token) is not None and following == "("
        for token, following in zip(found, found[1:])
    )


def demanded_successes(terms: "list[str]") -> "set[str]":
    """The needs a conjunction demands `success` of, each as a whole term."""
    matches = [match for match in map(SUCCESS_DEMAND.fullmatch, terms) if match]
    return {match.group("need") or match.group("needr") for match in matches}


def triggers(document: dict) -> dict:
    """A workflow's `on:` as a mapping, whichever of its three forms it takes."""
    # PyYAML reads the bare key `on` as the boolean True.
    found = document.get("on", document.get(True)) or {}
    if isinstance(found, str):
        return {found: None}
    return found if isinstance(found, dict) else {name: None for name in found}
