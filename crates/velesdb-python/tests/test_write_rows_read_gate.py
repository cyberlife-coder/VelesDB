"""A write returns the rows it wrote only to a caller who may read them.

``UPDATE`` / ``INSERT`` / ``UPSERT`` return their rows, a read of them: the
read gate is asked before the statement runs (core's contract,
``VELESQL_SPEC``, DML results). Under an observer that denies reads, the
statement runs and returns one row, ``{"affected_count": N}``.
"""

import shutil
import tempfile

import pytest

try:
    from velesdb import Database

    VELESDB_AVAILABLE = True
except (ImportError, AttributeError):
    VELESDB_AVAILABLE = False
    Database = None  # type: ignore[assignment,misc]

pytestmark = pytest.mark.skipif(
    not VELESDB_AVAILABLE,
    reason="VelesDB Python bindings not installed. Run: maturin develop",
)

VECTOR = [1.0, 0.0, 0.0, 0.0]


class _Reads:
    """Denies every read once ``deny`` is set; allows every write."""

    def __init__(self):
        self.deny = False

    def __call__(self, event, **fields):
        if event == "query_request" and self.deny:
            return False
        return None


@pytest.fixture
def denied_db():
    """Yield ``(db, reads)``: ``docs`` holds ids 1..4 with ``x = id``."""
    temp_dir = tempfile.mkdtemp()
    reads = _Reads()
    db = Database(temp_dir, observer=reads)
    docs = db.create_collection("docs", dimension=4)
    docs.upsert([{"id": i, "vector": VECTOR, "payload": {"x": i}} for i in range(1, 5)])
    reads.deny = True
    yield db, reads
    shutil.rmtree(temp_dir, ignore_errors=True)


def test_under_denial_a_write_returns_its_count_and_writes(denied_db):
    db, reads = denied_db
    with pytest.raises(Exception):
        db.execute_query("SELECT * FROM docs LIMIT 1")

    rows = db.execute_query("UPDATE docs SET y = 1 WHERE x > 1")
    assert [row["payload"] for row in rows] == [{"affected_count": 3}]
    rows = db.execute_query(
        "INSERT INTO docs (id, vector, x) VALUES (9, $v, 9)", params={"v": VECTOR}
    )
    assert [row["payload"] for row in rows] == [{"affected_count": 1}]

    reads.deny = False
    stored = db.execute_query("SELECT * FROM docs WHERE x = 2 LIMIT 1")
    assert stored[0]["payload"]["y"] == 1


def test_under_an_allow_a_write_returns_its_rows(denied_db):
    db, reads = denied_db
    reads.deny = False
    rows = db.execute_query("UPDATE docs SET y = 1 WHERE x > 3")
    assert [row["id"] for row in rows] == [4]
    assert rows[0]["payload"]["y"] == 1
