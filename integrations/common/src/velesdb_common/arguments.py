"""What a method does with an argument it accepts: honour it or refuse it.

The adapters' public methods end in ``**kwargs`` because the frameworks'
base classes do. An option a method does not read must not vanish there:
the caller who passed ``filter=`` to a search that ignores it gets an
unfiltered answer and no way to know. The checks every adapter needs for
that live here, once.
"""

from __future__ import annotations

import math
from typing import Any, Iterable, Mapping, Optional, Sized


def refuse_unknown_kwargs(
    method: str, kwargs: Mapping[str, Any], allowed: Iterable[str] = ()
) -> None:
    """Refuse the keyword arguments ``method`` does not read.

    Args:
        method: The public method's name, for the message.
        kwargs: What the method received in ``**kwargs``.
        allowed: The names the method reads from ``**kwargs``, or that the
            framework itself passes down and the method may ignore.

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
    raise TypeError(f"{method}() got {what} {names}{hint}")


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
