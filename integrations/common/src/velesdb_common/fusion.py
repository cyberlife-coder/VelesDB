"""Shared fusion strategy builder for VelesDB integrations.

Centralises ``build_fusion_strategy`` so that the integration packages
import one function instead of maintaining identical copies.

The name grammar itself (names, aliases, case, defaults) is velesdb-core's
``FusionStrategy::from_name``, read through the binding's
``velesdb.FusionStrategy.from_name``. Nothing of it is restated here: an
unset weight is core's default because core fills it in.
"""

from __future__ import annotations

import inspect
from functools import lru_cache
from typing import TYPE_CHECKING, FrozenSet, Optional

from velesdb_common._binding import binding_names
from velesdb_common.numeric import U32_MAX, integer, real

if TYPE_CHECKING:
    import velesdb

(_FusionStrategy,) = binding_names("FusionStrategy")


def build_fusion_strategy(
    fusion: str,
    fusion_params: Optional[dict] = None,
) -> velesdb.FusionStrategy:
    """Build a :class:`velesdb.FusionStrategy` from a string name and params.

    Args:
        fusion: Fusion strategy name, read with velesdb-core's grammar:
            ``"rrf"``, ``"weighted_rrf"``, ``"average"`` (``"avg"``),
            ``"maximum"`` (``"max"``), ``"weighted"`` or
            ``"relative_score"`` (``"rsf"``), case-insensitive.
        fusion_params: Optional parameters for the chosen strategy — only
            the ones it reads:

            - ``"rrf"``: ``{"k": 60}`` (default k=60)
            - ``"weighted_rrf"``: ``{"weights": [0.7, 0.3]}`` — required,
              one weight per query vector; ``{"k": 60}`` also applies
            - ``"average"``, ``"maximum"``: none
            - ``"weighted"``: ``{"avg_weight": 0.6, "max_weight": 0.3,
              "hit_weight": 0.1}``
            - ``"relative_score"`` / ``"rsf"``: ``{"dense_weight": 0.5,
              "sparse_weight": 0.5}``; a single weight implies the other.
              A binding that reads per-branch ``weights`` for it takes
              them instead — never both.

            Which keys a strategy reads is the signature of the binding's
            constructor of that strategy (``velesdb.FusionStrategy.rrf``,
            ...), not a list kept here.

    Returns:
        A configured :class:`velesdb.FusionStrategy` instance.

    Raises:
        ValueError: If *fusion* is not a strategy name core knows, a key of
            *fusion_params* is one the strategy does not read (core would
            ignore it and build the defaults), or the weights are invalid.
        TypeError: a parameter is not its kind of number, named: ``k`` an
            integer, a weight a finite real number (numpy's included); a
            ``bool`` is neither. A ``k`` outside the engine's ``u32``, or a
            weight that is not finite, raises ``ValueError``, named.
    """
    params = dict(fusion_params or {})
    kind = _strategy_kind(fusion)
    _refuse_unread_keys(fusion, kind, params)
    return _FusionStrategy.from_name(fusion, **_numbers(params))


def _numbers(params: dict) -> dict:
    """*params* with each value read as its kind of number, by name.

    ``k`` is a count; every other key is a weight, or a list of them.
    """
    read = {}
    for key, value in params.items():
        name = f"fusion_params[{key!r}]"
        if key == "k":
            read[key] = integer(name, value, minimum=0, maximum=U32_MAX)
        elif isinstance(value, (list, tuple)):
            read[key] = [real(f"{name}[{i}]", item) for i, item in enumerate(value)]
        else:
            read[key] = real(name, value)
    return read


def optional_fusion_strategy(
    fusion: Optional[str],
    fusion_params: Optional[dict] = None,
) -> Optional[velesdb.FusionStrategy]:
    """:func:`build_fusion_strategy` for a method where fusion is optional.

    Returns ``None`` when no *fusion* is named. *fusion_params* without a
    *fusion* would be read by nothing: it is refused.

    Raises:
        ValueError: *fusion_params* given without *fusion*, or as
            :func:`build_fusion_strategy` raises.
    """
    if fusion is None:
        if fusion_params is not None:
            raise ValueError(
                "fusion_params is read only with a fusion strategy: name one "
                "(fusion='rrf', ...) or leave fusion_params out."
            )
        return None
    return build_fusion_strategy(fusion, fusion_params)


def _strategy_kind(fusion: str) -> str:
    """The canonical strategy *fusion* names, as the binding reports it.

    ``weighted_rrf`` cannot be built without weights, so a name the
    binding refuses bare is asked again with one weight; an unknown name
    is refused both times and that refusal propagates.
    """
    try:
        probe = _FusionStrategy.from_name(fusion)
    except ValueError:
        probe = _FusionStrategy.from_name(fusion, weights=[1.0])
    return repr(probe).split("(", 1)[0].rpartition(".")[2]


@lru_cache(maxsize=None)
def _keys_read_by(kind: str) -> FrozenSet[str]:
    """The keyword parameters the binding's constructor of *kind* takes."""
    signature = inspect.signature(getattr(_FusionStrategy, kind))
    keys = {
        name
        for name, parameter in signature.parameters.items()
        if parameter.kind is not inspect.Parameter.VAR_POSITIONAL
    }
    if kind == "relative_score" and _relative_score_reads_branch_weights():
        keys.add("weights")
    return frozenset(keys)


@lru_cache(maxsize=None)
def _relative_score_reads_branch_weights() -> bool:
    """Whether this binding's ``relative_score`` reads ``weights`` (8.2.0 ignores them)."""
    weighted = _FusionStrategy.from_name("relative_score", weights=[0.25, 0.75])
    return repr(weighted) != repr(_FusionStrategy.from_name("relative_score"))


def _refuse_unread_keys(fusion: str, kind: str, params: dict) -> None:
    """Refuse a key *kind* does not read, and ``weights`` beside named weights."""
    read = _keys_read_by(kind)
    for key in params:
        if key not in read:
            raise ValueError(
                f"fusion_params key {key!r} is not read by the {kind!r} strategy "
                f"(fusion={fusion!r}); it reads {sorted(read) or 'no key'}."
            )
    if "weights" in params and kind == "relative_score" and read & params.keys() - {"weights"}:
        raise ValueError(
            "fusion_params key 'weights' and 'dense_weight' / 'sparse_weight' say "
            "the relative_score weights twice: give one or the other."
        )
