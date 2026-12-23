"""The one reading of a numeric argument, for every validator of the integrations.

An integer argument (a count, a dimension, a term id, a fusion ``k``) takes
an integral type: ``int`` or a numpy integer, never a ``bool`` and never a
float, even an integral one. A real argument (a weight, a threshold) takes
any real number — numpy's ``float32`` included — never a ``bool``, and must
be finite. Both return a plain Python number, and every refusal names the
argument.

``wrong_type`` / ``wrong_value`` let a validator keep the exception class
its callers catch (``SecurityError`` for the ``security`` validators).
"""

from __future__ import annotations

import math
import numbers
from typing import Any, Optional, Type

# The largest value of the engine's ``u32`` arguments (a traversal depth, a
# fusion ``k``): above it the binding raised an ``OverflowError`` that named
# nothing.
U32_MAX = 2**32 - 1

def _bounded(
    name: str,
    value: Any,
    minimum: Optional[float],
    maximum: Optional[float],
    wrong_value: Type[Exception],
) -> None:
    if minimum is not None and value < minimum:
        raise wrong_value(f"{name} must be at least {minimum}, got {value}")
    if maximum is not None and value > maximum:
        raise wrong_value(f"{name} must be at most {maximum}, got {value}")


def integer(
    name: str,
    value: Any,
    *,
    minimum: Optional[int] = None,
    maximum: Optional[int] = None,
    wrong_type: Type[Exception] = TypeError,
    wrong_value: Type[Exception] = ValueError,
) -> int:
    """``value`` as an ``int``, if it is an integer within the bounds.

    Raises:
        wrong_type: ``value`` is not of an integral type (a ``bool`` is not).
        wrong_value: ``value`` is out of the bounds.
    """
    # numpy's ``bool_`` is not an ``Integral``; Python's ``bool`` is one.
    if isinstance(value, bool) or not isinstance(value, numbers.Integral):
        raise wrong_type(f"{name} must be an integer, got {type(value).__name__}")
    number = int(value)
    _bounded(name, number, minimum, maximum, wrong_value)
    return number


def real(
    name: str,
    value: Any,
    *,
    minimum: Optional[float] = None,
    maximum: Optional[float] = None,
    wrong_type: Type[Exception] = TypeError,
    wrong_value: Type[Exception] = ValueError,
) -> float:
    """``value`` as a finite ``float``, if it is a real number within the bounds.

    Raises:
        wrong_type: ``value`` is not a real number (a ``bool`` is not).
        wrong_value: ``value`` is not finite, too large for a float, or out
            of the bounds.
    """
    if isinstance(value, bool):
        raise wrong_type(f"{name} must be a number, not bool")
    if not isinstance(value, numbers.Real):
        raise wrong_type(f"{name} must be a number, got {type(value).__name__}")
    try:
        number = float(value)
    except OverflowError:
        raise wrong_value(f"{name} must be a finite number, got one too large for a float") from None
    if not math.isfinite(number):
        raise wrong_value(f"{name} must be a finite number, got {number}")
    _bounded(name, number, minimum, maximum, wrong_value)
    return number


__all__ = ["U32_MAX", "integer", "real"]
