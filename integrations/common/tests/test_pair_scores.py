"""The score of one vector against another is the engine's, for every metric.

MMR weighs a candidate's relevance (the score the engine ranked it with)
against its redundancy with the candidates already picked. Both must be the
same similarity, on the same scale, or ``lambda_mult`` balances nothing: the
redundancy is ``pair_score`` of two stored vectors, read higher-is-closer
through the same transform as the relevance. These tests pin each formula
against the score a real collection returns for the same pair.
"""

import math
import random
import shutil
import tempfile

import pytest

import velesdb

_DIM = 6


def _real(rnd):
    return [rnd.uniform(-3.0, 3.0) for _ in range(_DIM)]


def _positive(rnd):
    return [rnd.uniform(0.0, 3.0) for _ in range(_DIM)]


def _bits(rnd):
    return [float(rnd.random() > 0.5) for _ in range(_DIM)]


# Each metric with the data it is meant for, and with real-valued data too:
# the formula must match the engine on whatever a caller stores.
_CASES = [
    ("cosine", _real),
    ("dot", _real),
    ("euclidean", _real),
    ("hamming", _bits),
    ("hamming", _real),
    ("jaccard", _positive),
    ("jaccard", _bits),
    ("jaccard", _real),
]


@pytest.fixture
def database():
    path = tempfile.mkdtemp(prefix="velesdb_pair_scores_")
    yield velesdb.Database(path)
    shutil.rmtree(path, ignore_errors=True)


def _engine_scores(database, metric, vectors):
    name = f"pairs_{metric}"
    if name in database.list_collections():
        database.delete_collection(name)
    database.create_collection(name, dimension=_DIM, metric=metric)
    collection = database.get_collection(name)
    collection.upsert(
        [{"id": i + 1, "vector": v, "payload": {}} for i, v in enumerate(vectors)]
    )
    query = vectors[0]
    return query, {
        r["id"] - 1: r["score"] for r in collection.search(query, top_k=len(vectors))
    }


@pytest.mark.parametrize("metric,make", _CASES, ids=lambda c: getattr(c, "__name__", c))
def test_the_score_of_a_pair_is_the_engines(database, metric, make):
    from velesdb_common.scores import pair_score

    rnd = random.Random(f"{metric}-{make.__name__}")
    vectors = [make(rnd) for _ in range(12)]
    query, scores = _engine_scores(database, metric, vectors)

    assert len(scores) == len(vectors)
    for index, engine_score in scores.items():
        if metric == "jaccard":
            # velesdb 8.2.0 and older return a ratio outside the metric's
            # range for negative components; later engines bring it to 0..1.
            engine_score = min(1.0, max(0.0, engine_score))
        assert pair_score(metric, query, vectors[index]) == pytest.approx(
            engine_score, rel=1e-4, abs=1e-4
        ), (metric, index)


def test_every_metric_of_the_engine_has_a_pair_score():
    from velesdb_common.scores import pair_score

    for metric in velesdb.DISTANCE_METRICS:
        assert math.isfinite(pair_score(metric, [1.0, 0.0], [0.5, 0.5]))


@pytest.mark.parametrize("metric", ["cosine", "jaccard"])
def test_zero_vectors_score_as_the_engine_scores_them(database, metric):
    from velesdb_common.scores import pair_score

    vectors = [[0.0] * _DIM, [1.0] * _DIM, [0.0] * _DIM]
    query, scores = _engine_scores(database, metric, vectors)

    for index, engine_score in scores.items():
        assert pair_score(metric, query, vectors[index]) == pytest.approx(engine_score)


def test_an_unknown_metric_is_refused_by_name():
    from velesdb_common.scores import pair_score

    with pytest.raises(ValueError, match="manhattan"):
        pair_score("manhattan", [1.0], [1.0])


@pytest.mark.parametrize("metric", ["cosine", "dot", "euclidean", "hamming", "jaccard"])
def test_a_pair_similarity_is_the_pair_score_read_like_a_search_score(metric):
    from velesdb_common.scores import pair_score, pair_similarity, score_to_similarity

    a, b = [0.9, 0.2, 0.7], [0.1, 0.8, 0.6]

    assert pair_similarity(metric, a, b) == score_to_similarity(
        metric, pair_score(metric, a, b)
    )
