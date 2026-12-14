import pytest
from velesdb_common import security
from velesdb_common.security import (
    validate_batch_size,
    validate_weight,
    validate_storage_mode,
    validate_named_sparse_vector,
    SecurityError,
    validate_text,
    validate_search_quality,
    validate_collection_name,
    ALLOWED_CONDITION_TYPES,
    ALLOWED_METRICS,
    ALLOWED_STORAGE_MODES,
    STORAGE_MODE_ALIASES,
)

_CANONICAL_CONDITION_TYPES = frozenset({
    "eq", "neq", "gt", "gte", "lt", "lte", "in", "contains",
    "is_null", "is_not_null", "and", "or", "not", "like", "ilike",
    "array_contains", "array_contains_any", "array_contains_all",
    "geo_distance", "geo_bbox",
})


def test_validate_text_rejects_empty_string():
    with pytest.raises(SecurityError, match="empty or whitespace-only"):
        validate_text("")


def test_validate_text_rejects_whitespace_only():
    with pytest.raises(SecurityError, match="empty or whitespace-only"):
        validate_text("   ")


def test_validate_batch_size_rejects_negative():
    with pytest.raises(SecurityError, match="non-negative"):
        validate_batch_size(-1)


def test_validate_batch_size_accepts_zero():
    assert validate_batch_size(0) == 0


def test_validate_batch_size_accepts_valid():
    assert validate_batch_size(100) == 100


def test_validate_weight_rejects_bool_true():
    with pytest.raises(SecurityError, match="not bool"):
        validate_weight(True)


def test_validate_weight_rejects_bool_false():
    with pytest.raises(SecurityError, match="not bool"):
        validate_weight(False)


def test_validate_weight_accepts_valid_float():
    assert validate_weight(0.5) == 0.5
    assert validate_weight(0.0) == 0.0
    assert validate_weight(1.0) == 1.0


def test_allowed_metrics_is_frozenset():
    assert isinstance(ALLOWED_METRICS, frozenset)


def test_allowed_storage_modes_is_frozenset():
    assert isinstance(ALLOWED_STORAGE_MODES, frozenset)


@pytest.mark.parametrize("mode", ["full", "sq8", "binary", "pq", "rabitq"])
def test_validate_storage_mode_accepts_all_modes(mode):
    assert validate_storage_mode(mode) == mode


@pytest.mark.parametrize("mode", ["FULL", "SQ8", "Binary", "PQ", "RaBitQ"])
def test_validate_storage_mode_accepts_case_insensitive(mode):
    assert validate_storage_mode(mode) == mode.lower()


@pytest.mark.parametrize("mode", ["invalid", "fp16", "int4", "", "sq4", "rabit"])
def test_validate_storage_mode_rejects_invalid(mode):
    with pytest.raises(SecurityError, match="Invalid storage mode"):
        validate_storage_mode(mode)


def test_validate_storage_mode_rejects_non_string():
    with pytest.raises(SecurityError, match="must be a string"):
        validate_storage_mode(42)


# ---------------------------------------------------------------------------
# ALLOWED_STORAGE_MODES exhaustive constant check
# ---------------------------------------------------------------------------

def test_allowed_storage_modes_exact_set():
    """ALLOWED_STORAGE_MODES must match the canonical set exactly."""
    if ALLOWED_STORAGE_MODES != frozenset({"full", "sq8", "binary", "pq", "rabitq"}):
        raise AssertionError(
            f"ALLOWED_STORAGE_MODES mismatch: {ALLOWED_STORAGE_MODES!r}"
        )


def test_allowed_metrics_exact_set():
    """ALLOWED_METRICS must match the canonical set exactly."""
    if ALLOWED_METRICS != frozenset({"cosine", "euclidean", "dot", "hamming", "jaccard"}):
        raise AssertionError(
            f"ALLOWED_METRICS mismatch: {ALLOWED_METRICS!r}"
        )


# ---------------------------------------------------------------------------
# Single-source-of-truth drift guard: when the compiled ``velesdb`` binding is
# present, the security constants must equal its exported name sets EXACTLY.
# This catches a core-vs-binding-vs-integration drift the literal checks above
# cannot (e.g. a new core variant the binding picked up but a stale literal did
# not). Skipped only when the wheel is not built.
# ---------------------------------------------------------------------------

def test_allowed_metrics_equals_binding_exactly():
    velesdb = pytest.importorskip("velesdb")
    binding = frozenset(velesdb.DISTANCE_METRICS)
    if ALLOWED_METRICS != binding:
        raise AssertionError(
            f"ALLOWED_METRICS {ALLOWED_METRICS!r} != velesdb.DISTANCE_METRICS {binding!r}"
        )


def test_allowed_storage_modes_equals_binding_exactly():
    velesdb = pytest.importorskip("velesdb")
    binding = frozenset(velesdb.STORAGE_MODES)
    if ALLOWED_STORAGE_MODES != binding:
        raise AssertionError(
            f"ALLOWED_STORAGE_MODES {ALLOWED_STORAGE_MODES!r} "
            f"!= velesdb.STORAGE_MODES {binding!r}"
        )


def test_allowed_condition_types_is_frozenset():
    assert isinstance(ALLOWED_CONDITION_TYPES, frozenset)


def test_allowed_condition_types_exact_set():
    """ALLOWED_CONDITION_TYPES must match the canonical core vocabulary exactly."""
    if ALLOWED_CONDITION_TYPES != _CANONICAL_CONDITION_TYPES:
        raise AssertionError(
            f"ALLOWED_CONDITION_TYPES mismatch: {ALLOWED_CONDITION_TYPES!r}"
        )


def test_allowed_condition_types_equals_binding_exactly():
    velesdb = pytest.importorskip("velesdb")
    binding = frozenset(velesdb.CONDITION_TYPES)
    if ALLOWED_CONDITION_TYPES != binding:
        raise AssertionError(
            f"ALLOWED_CONDITION_TYPES {ALLOWED_CONDITION_TYPES!r} "
            f"!= velesdb.CONDITION_TYPES {binding!r}"
        )


# ---------------------------------------------------------------------------
# Type errors — non-string inputs
# ---------------------------------------------------------------------------

@pytest.mark.parametrize("bad_value", [None, True, False, [], {}])
def test_validate_storage_mode_rejects_non_string_types(bad_value):
    with pytest.raises(SecurityError, match="must be a string"):
        validate_storage_mode(bad_value)


# ---------------------------------------------------------------------------
# Whitespace — no implicit strip; treated as invalid mode
# ---------------------------------------------------------------------------

@pytest.mark.parametrize("mode", [" pq ", "rabitq ", " full"])
def test_validate_storage_mode_rejects_whitespace_padded(mode):
    with pytest.raises(SecurityError, match="Invalid storage mode"):
        validate_storage_mode(mode)


# ---------------------------------------------------------------------------
# Null bytes — rejected as invalid mode
# ---------------------------------------------------------------------------

def test_validate_storage_mode_rejects_null_bytes():
    with pytest.raises(SecurityError, match="Invalid storage mode"):
        validate_storage_mode("pq\x00")


# ---------------------------------------------------------------------------
# Alias resolution — canonical name must be returned
# ---------------------------------------------------------------------------

@pytest.mark.parametrize("alias,expected_canonical", [
    ("f32", "full"),
    ("int8", "sq8"),
    ("bit", "binary"),
    ("product_quantization", "pq"),
    ("product-quantization", "pq"),
])
def test_validate_storage_mode_resolves_alias(alias, expected_canonical):
    result = validate_storage_mode(alias)
    if result != expected_canonical:
        raise AssertionError(
            f"alias '{alias}' → '{result}', expected '{expected_canonical}'"
        )


# ---------------------------------------------------------------------------
# Alias resolution is case-insensitive
# ---------------------------------------------------------------------------

@pytest.mark.parametrize("alias,expected_canonical", [
    ("F32", "full"),
    ("INT8", "sq8"),
    ("BIT", "binary"),
    ("Product_Quantization", "pq"),
    ("PRODUCT-QUANTIZATION", "pq"),
])
def test_validate_storage_mode_resolves_alias_case_insensitive(alias, expected_canonical):
    result = validate_storage_mode(alias)
    if result != expected_canonical:
        raise AssertionError(
            f"alias '{alias}' → '{result}', expected '{expected_canonical}'"
        )


# ---------------------------------------------------------------------------
# Near-miss aliases — must be rejected (not silently accepted)
# ---------------------------------------------------------------------------

@pytest.mark.parametrize("near_miss", ["f16", "int16", "bits"])
def test_validate_storage_mode_rejects_near_miss_aliases(near_miss):
    with pytest.raises(SecurityError, match="Invalid storage mode"):
        validate_storage_mode(near_miss)


# ---------------------------------------------------------------------------
# STORAGE_MODE_ALIASES constant check
# ---------------------------------------------------------------------------

def test_storage_mode_aliases_maps_all_expected_keys():
    """STORAGE_MODE_ALIASES must cover every alias the Rust core accepts."""
    expected_aliases = {"f32", "int8", "bit", "product_quantization", "product-quantization"}
    missing = expected_aliases - set(STORAGE_MODE_ALIASES.keys())
    extra = set(STORAGE_MODE_ALIASES.keys()) - expected_aliases
    if missing or extra:
        raise AssertionError(
            f"STORAGE_MODE_ALIASES mismatch — missing: {missing}, extra: {extra}"
        )


def test_storage_mode_aliases_all_values_are_canonical():
    """Every value in STORAGE_MODE_ALIASES must be a member of ALLOWED_STORAGE_MODES."""
    invalid = {
        alias: canonical
        for alias, canonical in STORAGE_MODE_ALIASES.items()
        if canonical not in ALLOWED_STORAGE_MODES
    }
    if invalid:
        raise AssertionError(
            f"Aliases point to non-canonical names: {invalid}"
        )


def test_validate_named_sparse_vector_accepts_flat():
    """A flat dict[int, float] is accepted (default unnamed sparse index)."""
    sv = {0: 1.5, 7: 0.8}
    assert validate_named_sparse_vector(sv) == sv


def test_validate_named_sparse_vector_accepts_named_mapping():
    """A dict[str, dict[int, float]] names one or more sparse indexes."""
    sv = {"bge_m3": {0: 1.5}, "splade": {5: 0.1}}
    assert validate_named_sparse_vector(sv) == sv


def test_validate_named_sparse_vector_rejects_non_dict():
    with pytest.raises(SecurityError, match="must be a dict"):
        validate_named_sparse_vector("nope")


def test_validate_named_sparse_vector_rejects_named_inner_non_dict():
    with pytest.raises(SecurityError, match="must map to a dict"):
        validate_named_sparse_vector({"bge_m3": [1, 2, 3]})


def test_validate_named_sparse_vector_rejects_named_inner_bad_entry():
    """Inner dicts are validated like a flat sparse vector (int keys only)."""
    with pytest.raises(SecurityError, match="keys must be int"):
        validate_named_sparse_vector({"bge_m3": {"x": 1.0}})


def test_validate_named_sparse_vector_empty_dict_is_flat():
    """An empty dict has no string keys, so it is treated as a flat vector."""
    assert validate_named_sparse_vector({}) == {}


class TestSearchQualityIsCoresGrammar:
    """search_quality is checked by velesdb-core's parser, through the
    binding, so it accepts and refuses exactly what a search does (#2275)."""

    def test_out_of_range_efs_are_refused(self):
        for mode in ["custom:8", "custom:4097", "custom:99999999",
                     "adaptive:0:512", "adaptive:32:4097", "adaptive:5000:32",
                     "custom:\u0661\u0666", "custom:16\n",
                     "custom:" + "9" * 5000, "adaptive:16:" + "9" * 5000]:
            with pytest.raises(SecurityError):
                validate_search_quality(mode)

    def test_the_bounds_are_accepted(self):
        for mode in ["custom:16", "custom:4096", "adaptive:16:4096"]:
            assert validate_search_quality(mode) == mode

    def test_a_signed_ef_is_accepted_as_core_accepts_it(self):
        # Core reads an ef as an integer, sign included; the regex this
        # package used to carry refused it.
        assert validate_search_quality("custom:+256") == "custom:+256"

    def test_the_refusal_carries_cores_message(self):
        import velesdb

        with pytest.raises(ValueError) as core:
            velesdb.validate_search_quality("adaptive:5000:32")
        with pytest.raises(SecurityError) as ours:
            validate_search_quality("adaptive:5000:32")
        assert str(core.value) in str(ours.value)
        assert "5000" in str(ours.value)


def test_search_quality_type_is_checked_before_core_reads_it():
    with pytest.raises(SecurityError, match="must be a string"):
        validate_search_quality(42)


def test_collection_name_matches_the_core_validator():
    """Parity with velesdb-core::validate_collection_name — 128-char cap,
    no leading hyphen, no Windows reserved device name (#2095 finding B)."""
    assert validate_collection_name("docs_v2-9x") == "docs_v2-9x"
    assert validate_collection_name("a" * 128) == "a" * 128
    with pytest.raises(SecurityError, match="128"):
        validate_collection_name("a" * 129)
    with pytest.raises(SecurityError, match="cannot start with a hyphen"):
        validate_collection_name("-docs")
    with pytest.raises(SecurityError, match="Windows reserved"):
        validate_collection_name("con")
    with pytest.raises(SecurityError, match="cannot be empty"):
        validate_collection_name("")


# --- metric names: core's grammar, through the binding -----------------------
# ``validate_metric`` compared the lowercased name with the canonical list,
# so it refused every alias core reads ("l2", "ip", "inner", "dotproduct"):
# a collection the binding creates for ``metric="l2"`` could not be opened
# through an adapter with the same argument.

@pytest.mark.parametrize(
    "name, canonical",
    [("cosine", "cosine"), ("COSINE", "cosine"), ("l2", "euclidean"), ("L2", "euclidean"),
     ("ip", "dot"), ("inner", "dot"), ("dotproduct", "dot"), ("Hamming", "hamming"),
     ("jaccard", "jaccard")],
)
def test_a_metric_alias_core_reads_is_its_canonical_name(name, canonical):
    import velesdb

    assert velesdb.metric_normalize(name) == canonical
    assert security.validate_metric(name) == canonical


@pytest.mark.parametrize("name", ["manhattan", "cos", "", "l3"])
def test_a_metric_core_does_not_know_is_refused(name):
    with pytest.raises(SecurityError, match="Invalid metric"):
        security.validate_metric(name)


def test_every_canonical_metric_is_accepted_and_nothing_is_listed_twice():
    import velesdb

    for name in velesdb.DISTANCE_METRICS:
        assert security.validate_metric(name) == name
    assert not hasattr(security, "METRIC_ALIASES")


@pytest.mark.parametrize("metric", [None, 7, ["cosine"]])
def test_a_metric_that_is_not_a_string_is_refused_before_core_reads_it(metric):
    with pytest.raises(SecurityError, match="must be a string"):
        security.validate_metric(metric)


# --- a name is the whole string ---------------------------------------------
# ``re.match(r"^...$")`` lets a trailing newline through: ``$`` matches before
# it. ``"docs\n"`` was a valid collection name and ``"col\n"`` a valid column.

@pytest.mark.parametrize("name", ["docs\n", "docs\r\n", "a\nb"])
def test_a_collection_name_with_a_line_end_is_refused(name):
    with pytest.raises(SecurityError):
        security.validate_collection_name(name)


@pytest.mark.parametrize("name", ["col\n", "a.b\n"])
def test_a_column_name_with_a_line_end_is_refused(name):
    with pytest.raises(SecurityError):
        security.validate_column_name(name)


def test_validate_weight_refuses_nan():
    """NaN compares false to both bounds; it was accepted as a weight."""
    with pytest.raises(SecurityError, match="lambda_mult"):
        validate_weight(float("nan"), "lambda_mult")


def test_validate_weight_names_the_parameter_for_a_bool():
    with pytest.raises(SecurityError, match="lambda_mult must be a number, not bool"):
        validate_weight(True, "lambda_mult")


@pytest.mark.parametrize("dimension", [True, 2.0, "4", 0, 65_537])
def test_validate_dimension_names_the_argument_it_reads(dimension):
    # A store's ``embedding_dim`` and a memory's ``dimension`` are refused
    # under the name the caller wrote.
    with pytest.raises(SecurityError, match="embedding_dim"):
        security.validate_dimension(dimension, name="embedding_dim")


def test_validate_dimension_keeps_a_dimension_in_range():
    assert security.validate_dimension(4, name="embedding_dim") == 4
