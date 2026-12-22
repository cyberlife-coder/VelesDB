"""What a point's payload holds: the adapter's own fields, and the metadata whole.

Every store writes a few payload fields itself — the text, the document or
node id — next to the caller's metadata, flat in one JSON object. Two
things must not happen there, and each adapter used to decide them alone:
a metadata key overwriting one of those fields (the document's text
replaced by a metadata value), and a metadata value left out because of
its type. This module is the one rule.
"""

from __future__ import annotations

from typing import Any, Dict, Iterable, Mapping, Optional


def merge_metadata(
    fields: Mapping[str, Any],
    metadata: Optional[Mapping[Any, Any]],
    reserved: Iterable[str] = (),
) -> Dict[str, Any]:
    """The payload of a point: ``fields`` plus ``metadata``, nothing dropped.

    Args:
        fields: The payload fields the store writes itself for this point.
        metadata: The caller's metadata. Stored as given — lists, nested
            dicts and ``None`` included; the engine's payload is JSON.
        reserved: Field names the store owns but does not write on every
            point; they are refused like the keys of ``fields``.

    Returns:
        A new dict; neither argument is modified.

    Raises:
        TypeError: If a metadata key is not a string.
        ValueError: If a metadata key is one of the store's own fields.
            The message names the key and the fields, so the caller knows
            what to rename.
    """
    payload = dict(fields)
    if not metadata:
        return payload
    owned = set(fields) | set(reserved)
    _refuse_non_string_keys(metadata)
    clashes = [key for key in metadata if key in owned]
    if clashes:
        raise ValueError(_clash_message(clashes, owned))
    payload.update(metadata)
    return payload


def _refuse_non_string_keys(metadata: Mapping[Any, Any]) -> None:
    for key in metadata:
        if not isinstance(key, str):
            raise TypeError(
                f"Metadata keys must be strings, got {key!r} ({type(key).__name__})"
            )


def _clash_message(clashes: list, owned: set) -> str:
    names = ", ".join(repr(key) for key in clashes)
    fields = ", ".join(repr(name) for name in sorted(owned))
    if len(clashes) == 1:
        subject = f"Metadata key {names} is a payload field"
    else:
        subject = f"Metadata keys {names} are payload fields"
    return (
        f"{subject} this store writes itself ({fields}): "
        "rename it in the metadata — it would overwrite the stored value"
    )
