#!/usr/bin/env python3
"""Find what a Markdown page shows as code.

`code_regions(markdown)` yields fenced blocks (also inside a list or a
blockquote, without their indentation or their `>`), indented blocks, `<pre>`
blocks and code spans written on one line, each with the line it starts on and
its fence language. A code span that runs over several lines is not a region.

`scripts/doc_shell_lexer.py` reads a region command by command and offers this
function under its own name too: the two were one module until it outgrew the
size a file is held to.
"""

from __future__ import annotations

import html
import re
from dataclasses import dataclass
from typing import Iterator

@dataclass
class Region:
    #: The line of the page on which `text` starts.
    line: int
    language: str
    text: str


FENCE = re.compile(r"^(?P<lead>[ \t]*(?:>[ \t]?)*[ \t]*)(?P<marks>`{3,}|~{3,})[ \t]*(?P<info>[^`\n]*)$")
QUOTE_MARK = re.compile(r"^[ \t]*>[ \t]?")
PRE = re.compile(r"<pre\b[^>]*>(.*?)</pre\s*>", re.IGNORECASE | re.DOTALL)
TAG = re.compile(r"</?code\b[^>]*>", re.IGNORECASE)
SPAN = re.compile(r"(?<!`)(`+)(?!`)(.+?)(?<!`)\1(?!`)")
INDENTED = re.compile(r"^(?: {4}|\t)(.*\S.*)$")


def _unlead(line: str, lead: str) -> str:
    """`line` without the blockquote marks and the indentation of its fence."""
    for _ in range(lead.count(">")):
        line = QUOTE_MARK.sub("", line, count=1)
    indent = len(lead) - len(lead.rstrip(" \t")) if ">" not in lead else len(lead.rsplit(">", 1)[1].removeprefix(" "))
    return line[min(indent, len(line) - len(line.lstrip(" \t"))) :]


class _Page:
    """The lines of a page, the fenced ones blanked as they are read."""

    def __init__(self, markdown: str) -> None:
        self.lines = markdown.replace("\r\n", "\n").removesuffix("\n").split("\n")
        self.regions: list[Region] = []

    def fences(self) -> None:
        index = 0
        while index < len(self.lines):
            opening = FENCE.match(self.lines[index])
            index = self._fence(index, opening) if opening else index + 1

    def _fence(self, start: int, opening: re.Match[str]) -> int:
        lead, marks = opening["lead"], opening["marks"]
        body, index = [], start + 1
        while index < len(self.lines):
            line = _unlead(self.lines[index], lead)
            closing = line.strip()
            if closing.startswith(marks) and set(closing) == {marks[0]}:
                break
            body.append(line)
            index += 1
        language = (opening["info"].split() or [""])[0].lower()
        self.regions.append(Region(start + 2, language, "".join(line + "\n" for line in body)))
        self.lines[start : index + 1] = [""] * (min(index + 1, len(self.lines)) - start)
        return index + 1

    def pre_blocks(self) -> None:
        prose = "\n".join(self.lines)
        for found in PRE.finditer(prose):
            line = prose.count("\n", 0, found.start()) + 1
            self.regions.append(Region(line, "", html.unescape(TAG.sub("", found.group(1)))))
            last = line + found.group().count("\n")
            self.lines[line - 1 : last] = [""] * (last - line + 1)

    def indented(self) -> None:
        index = 0
        while index < len(self.lines):
            after_blank = index == 0 or not self.lines[index - 1].strip()
            index = self._indented(index) if after_blank and INDENTED.match(self.lines[index]) else index + 1

    def _indented(self, start: int) -> int:
        index, last = start, start
        while index < len(self.lines) and (INDENTED.match(self.lines[index]) or not self.lines[index].strip()):
            last = index if self.lines[index].strip() else last
            index += 1
        body = [line[1:] if line.startswith("\t") else line[4:] for line in self.lines[start : last + 1]]
        self.regions.append(Region(start + 1, "", "".join(line + "\n" for line in body)))
        self.lines[start : last + 1] = [""] * (last + 1 - start)
        return last + 1

    def spans(self) -> None:
        for number, line in enumerate(self.lines, start=1):
            for found in SPAN.finditer(line):
                self.regions.append(Region(number, "", found.group(2)))


def code_regions(markdown: str) -> Iterator[Region]:
    """Yield what a page shows as code, in the order of its lines."""
    page = _Page(markdown)
    page.fences()
    page.pre_blocks()
    page.indented()
    page.spans()
    yield from sorted(page.regions, key=lambda region: region.line)
