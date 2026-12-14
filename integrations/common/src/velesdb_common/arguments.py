"""What a method does with an argument it accepts: honour it or refuse it.

The adapters' public methods end in ``**kwargs`` because the frameworks'
base classes do. An option a method does not read must not vanish there:
the caller who passed ``filter=`` to a search that ignores it gets an
unfiltered answer and no way to know. The checks every adapter needs for
that live here, once.
"""

from __future__ import annotations

import math
from typing import Any, Iterable, Iterator, List, Mapping, Optional, Sequence, Sized


def refuse_unknown_kwargs(
    method: str, kwargs: Mapping[str, Any], allowed: Iterable[str] = (), *, when: str = ""
) -> None:
    """Refuse the keyword arguments ``method`` does not read.

    Args:
        method: The public method's name, for the message.
        kwargs: What the method received in ``**kwargs``.
        allowed: The names the method reads from ``**kwargs``, or that the
            framework itself passes down and the method may ignore.
        when: What makes the keywords unread, put after ``method()`` in the
            message, e.g. ``"in mode 'hybrid'"``.

    Raises:
        TypeError: naming every unknown keyword and, when there are any,
            the ones the method does read.
    """
    known = sorted(set(allowed))
    unknown = sorted(set(kwargs) - set(known))
    if not unknown:
        return
    names = ", ".join(repr(name) for name in unknown)
    what = "an unexpected keyword argument" if len(unknown) == 1 else "unexpected keyword arguments"
    hint = ""
    if known:
        hint = ". Through **kwargs it reads " + ", ".join(repr(name) for name in known)
    after = f" {when}" if when else ""
    raise TypeError(f"{method}(){after} got {what} {names}{hint}")


def validate_score_threshold(score_threshold: Any) -> Optional[float]:
    """Return ``score_threshold`` if a result can be compared with it.

    ``None`` means no threshold.

    Raises:
        TypeError: for anything but a number (a ``bool`` is not one here).
        ValueError: for NaN or an infinity, which keep or drop every result
            whatever its score.
    """
    if score_threshold is None:
        return None
    if isinstance(score_threshold, bool) or not isinstance(score_threshold, (int, float)):
        raise TypeError(
            f"score_threshold must be a number, got {type(score_threshold).__name__}"
        )
    if not math.isfinite(score_threshold):
        raise ValueError(f"score_threshold must be a finite number, got {score_threshold}")
    return score_threshold


def require_one_per_item(item: str, count: int, **per_item: Optional[Sized]) -> None:
    """Refuse a per-item list that is not as long as the items.

    A list shorter than the items used to leave the last ones without their
    metadata, or under a generated id; a longer one was cut.

    Args:
        item: What is counted, singular (``"text"``, ``"node"``).
        count: How many items the call writes.
        **per_item: The lists that go with the items, by argument name.
            ``None`` — the argument was not given — is not counted.

    Raises:
        ValueError: naming the argument and both lengths.
    """
    for name, values in per_item.items():
        if values is not None and len(values) != count:
            raise ValueError(
                f"{name} has {len(values)} entries for {count} {item}s: "
                f"pass exactly one per {item}, or none"
            )


def require_count(name: str, value: Any, *, minimum: int = 1) -> int:
    """Return ``value`` if it is a whole number of at least ``minimum``.

    The one check of ``batch_size``, ``top_k`` and ``max_depth``: a negative
    one used to reach ``range()`` or the engine and come back as an empty
    write or an ``OverflowError``.

    Args:
        name: The argument's name, for the message.
        value: What the caller passed.
        minimum: The smallest value that means something.

    Raises:
        TypeError: for anything but an ``int`` (a ``bool`` is not one here).
        ValueError: below ``minimum``; names the argument and the value.
    """
    if isinstance(value, bool) or not isinstance(value, int):
        raise TypeError(f"{name} must be an integer, got {type(value).__name__}")
    if value < minimum:
        raise ValueError(f"{name} must be at least {minimum}, got {value}")
    return value


def refuse_vectors_on_metadata_only(collection_name: str, item: str, ids: Sequence[str]) -> None:
    """Refuse a write of items that carry a vector to a metadata-only collection.

    Such a collection stores no vector, dense or sparse. The 8.2.0 binding's
    ``upsert_metadata`` took a row with one and dropped the vector; the
    current binding refuses a dense one and drops a sparse one. The adapter
    refuses it here, before anything is written, the same on every binding.

    Args:
        collection_name: The metadata-only collection written to.
        item: What is written, singular (``"document"``).
        ids: The ids of the items that carry a vector; none is fine.

    Raises:
        ValueError: naming the collection and the items.
    """
    if ids:
        raise ValueError(
            f"The metadata-only collection '{collection_name}' stores no vector, and "
            f"{len(ids)} {item}s carry one (dense or sparse); nothing was written. "
            f"Write them to a vector collection, or drop their vectors: {list(ids)[:10]}"
        )


def in_batches(items: Sequence[Any], batch_size: int) -> Iterator[List[Any]]:
    """Cut ``items`` into lists of ``batch_size``, the last one shorter.

    The one batching loop of the streaming writes. ``batch_size`` is checked
    here, before the first batch, so a refusal writes nothing.

    Raises:
        TypeError, ValueError: from :func:`require_count`.
    """
    size = require_count("batch_size", batch_size)
    return (list(items[start : start + size]) for start in range(0, len(items), size))
