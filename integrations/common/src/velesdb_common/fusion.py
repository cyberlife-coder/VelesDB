"""Shared fusion strategy builder for VelesDB integrations.

Centralises ``build_fusion_strategy`` so that the integration packages
import one function instead of maintaining identical copies.

The name grammar itself (names, aliases, case, defaults) is velesdb-core's
``FusionStrategy::from_name``, read through the binding's
``velesdb.FusionStrategy.from_name``. Nothing of it is restated here: an
unset weight is core's default because core fills it in.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Optional

from velesdb_common._binding import binding_names

if TYPE_CHECKING:
    import velesdb

(_FusionStrategy,) = binding_names("FusionStrategy")

# The keyword parameters ``velesdb.FusionStrategy.from_name`` accepts.
_FROM_NAME_PARAMS = (
    "k",
    "avg_weight",
    "max_weight",
    "hit_weight",
    "dense_weight",
    "sparse_weight",
    "weights",
)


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
        fusion_params: Optional parameters for the chosen strategy:

            - ``"rrf"``: ``{"k": 60}`` (default k=60)
            - ``"weighted_rrf"``: ``{"weights": [0.7, 0.3]}`` — required,
              one weight per query vector; ``{"k": 60}`` also applies
            - ``"weighted"``: ``{"avg_weight": 0.6, "max_weight": 0.3,
              "hit_weight": 0.1}``
            - ``"relative_score"`` / ``"rsf"``: ``{"dense_weight": 0.5,
              "sparse_weight": 0.5}``; a single weight implies the other

    Returns:
        A configured :class:`velesdb.FusionStrategy` instance.

    Raises:
        ValueError: If *fusion* is not a strategy name core knows, or the
            weights are invalid.
    """
    params = fusion_params or {}
    known = {key: params[key] for key in _FROM_NAME_PARAMS if key in params}
    return _FusionStrategy.from_name(fusion, **known)
