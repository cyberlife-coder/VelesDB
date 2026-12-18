"""The EXPLAIN contract on the Python binding.

* ``Database.explain`` / ``explain_analyze`` / ``execute_query("EXPLAIN …")``
  answer the one table every surface shares:
  ``conformance/explain_contract_cases.json``
  (``docs/VELESQL_SPEC.md``, EXPLAIN).
"""

import json
import pathlib
import shutil
import tempfile

import pytest

try:
    import velesdb

    VELESDB_AVAILABLE = True
except (ImportError, AttributeError):
    VELESDB_AVAILABLE = False

pytestmark = pytest.mark.skipif(not VELESDB_AVAILABLE, reason="velesdb not built")

TABLE_PATH = (
    pathlib.Path(__file__).resolve().parents[3] / "conformance" / "explain_contract_cases.json"
)


@pytest.fixture
def db():
    """``docs`` and ``other``: points 1..6, ``cat`` a (even) / b (odd),
    ``x = id``, an edge 1 -> 2 labelled ``REL`` in each."""
    path = tempfile.mkdtemp()
    database = velesdb.Database(path)
    for name in ("docs", "other"):
        collection = database.create_collection(name, dimension=4, metric="cosine")
        collection.upsert(
            [
                {
                    "id": i,
                    "vector": [1.0, i * 0.1, 0.0, 0.0],
                    "payload": {"cat": "a" if i % 2 == 0 else "b", "x": i},
                }
                for i in range(1, 7)
            ]
        )
        database.execute_query(f"INSERT EDGE INTO {name} (source = 1, target = 2, label = 'REL')")
    yield database
    shutil.rmtree(path, ignore_errors=True)


def _class(call):
    """The class of an outcome, as the table names it."""
    try:
        call()
    except Exception as error:  # noqa: BLE001 - the class is what is under test
        message = str(error)
        for needle, name in (
            ("parse error", "syntax"),
            ("VELES-038", "unbound"),
            ("EXPLAIN plans a read", "write"),
            ("nothing to plan", "nothing"),
        ):
            if needle in message:
                return name
        return f"unexpected: {type(error).__name__}: {message}"
    return "ok"


def _case_mismatches(db, case, params):
    """What ``case`` answers on each entry point that the table does not say."""
    sql, name = case["sql"], case["name"]
    entries = {
        "plan": lambda: db.explain(sql, params=params),
        "analyze": lambda: db.explain_analyze(sql, params=params),
        "text": lambda: db.execute_query(f"EXPLAIN {sql}", params),
    }
    got = {entry: _class(call) for entry, call in entries.items()}
    wrong = [
        f"{name} {entry}: {got[entry]}, table says {case[entry]}"
        for entry in entries
        if got[entry] != case[entry]
    ]
    if got["analyze"] == "ok":
        wrong += _rows_mismatch(db, case, params)
    if got["plan"] == "ok":
        wrong += _tree_mismatch(db, case, params)
    return wrong


def _rows_mismatch(db, case, params):
    """``actual_rows`` is the rows the statement returns."""
    if "actual_rows" not in case:
        return []
    stats = db.explain_analyze(case["sql"], params=params)["actual_stats"]
    if stats["actual_rows"] == case["actual_rows"]:
        return []
    return [f"{case['name']} actual_rows: {stats}"]


def _tree_mismatch(db, case, params):
    """The plan tree names every collection the case says it reads."""
    tree = str(db.explain(case["sql"], params=params)["tree"])
    return [
        f"{case['name']} tree does not name {collection}: {tree}"
        for collection in case.get("tree_mentions", [])
        if collection not in tree
    ]


def _writes_seen(db):
    """No case writes: docs keeps its 6 points and no collection appears."""
    names = db.list_collections()
    docs = db.get_collection("docs") if "docs" in names else None
    seen = []
    if docs is None or len(docs.query("SELECT * FROM docs LIMIT 100")) != 6:
        seen.append(f"a case wrote to docs: {names}")
    if "fresh" in names:
        seen.append("a case created the collection fresh")
    return seen


def test_every_entry_point_answers_the_table(db):
    table = json.loads(TABLE_PATH.read_text())
    wrong = []
    for case in table["cases"]:
        wrong += _case_mismatches(db, case, case.get("params", table["default_params"]))
    wrong += _writes_seen(db)
    assert not wrong, "\n".join(wrong)
