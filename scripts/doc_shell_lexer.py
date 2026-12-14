#!/usr/bin/env python3
"""Read the code of a Markdown page the way a shell would: region by region,
command by command, word by word.

Why a lexer. A guard that looks for `curl ` in the text of a page has to guess
where the command starts, where it ends and which quotes belong to it, and each
guess was a shape that slipped through: an apostrophe in a comment above the
command, a line break right after the command word, a `$(...)` before the body,
`/usr/bin/curl`, a `<pre>` block. Reading every code region from its first
character removes the guesses: by the time a command word is met, everything
before it has been read.

Two things are offered.

`code_regions(markdown)` yields what a page shows as code: fenced blocks (also
inside a list or a blockquote, without their indentation or their `>`), indented
blocks, `<pre>` blocks and code spans written on one line. A code span that
runs over several lines is not a region.

`lex(text, language)` reads one region and returns its commands, each a list of
words with its line and what feeds its standard input, and its comments. The
fence language selects the rules: PowerShell (`powershell`, `ps1`, `pwsh`) for
`''` and `""` doubling, back-tick escapes and the `\\"` of Windows PowerShell
5.1; cmd (`cmd`, `bat`, `batch`, `dos`) for the double quote alone, which ends
at its line, the caret, `%NAME%` and `rem`; POSIX shell for everything else,
an unlabelled block included.
In a block read as POSIX shell a back-tick or a caret right before a line
break also continues the command, because an unlabelled block is often one of
the other two.

A word keeps what it expands as written (`$BODY`, `$(cat f)`, `%BODY%`), says
so in `hidden` when it is nothing else and in `expands` whenever part of it is
one: the lexer expands nothing and runs nothing. It also keeps its `source`,
the text it was read from with its quotes and line breaks. Control flow is
not interpreted either: `then`, `do` and `{` are words.

When a quote, a substitution or a here-document is never closed, reading stops
there. `Lexed.unread` then says what was opened and on which line, and holds
the text of the region from the end of the last command read whole: what was
not read is returned, not skipped. That text starts before the opening, at the
command it cuts, because a quote left open is often the second half of the
mistake: the apostrophe of `it's` opens a quote that the first quote of a body
further down closes, and the one left open is the body's last.
"""

from __future__ import annotations

import html
import re
from dataclasses import dataclass, field
from typing import Iterator

CURL = re.compile(r"(?:.*[/\\])?curl(?:\.exe)?", re.IGNORECASE)


def is_curl(word: str) -> bool:
    """True when the base name of `word` is `curl` or `curl.exe`, in any case."""
    return CURL.fullmatch(word) is not None


@dataclass
class Word:
    text: str
    line: int
    quoted: bool = False
    #: What the word stands for when it is one expansion and nothing else.
    hidden: str = ""
    #: True when a shell would expand part of it: a variable, a substitution
    #: or an arithmetic expansion, alone or among other text. A `$` kept
    #: literal by single quotes or by an escape is not one.
    expands: bool = False
    #: The text the word was read from, quotes and line breaks included.
    source: str = ""


@dataclass
class Stdin:
    #: "a here-document", "a file", "a pipe", or what `Word.hidden` says.
    kind: str
    text: str = ""
    line: int = 0


@dataclass
class Command:
    line: int
    words: list[Word] = field(default_factory=list)
    stdin: Stdin | None = None
    #: What separates it from the command before: `;`, `&`, `&&`, `||`, `|`,
    #: a parenthesis, a line break, or nothing at the start of its region.
    follows: str = ""
    #: True when no blank stands on either side of that separator, as in
    #: `?a=1&b=2`: one word for the reader, two commands for the shell.
    glued: bool = False


@dataclass
class Comment:
    line: int
    text: str


@dataclass
class Unread:
    """A quote, a substitution or a here-document the region never closes."""

    what: str
    #: The line of the opening.
    line: int
    #: The region from the end of the last command read whole.
    text: str


@dataclass
class Lexed:
    commands: list[Command]
    comments: list[Comment]
    unread: Unread | None


class _Unclosed(Exception):
    def __init__(self, what: str, pos: int) -> None:
        super().__init__(what)
        self.what, self.pos = what, pos


@dataclass
class _Here:
    command: Command
    delimiter: str
    tabs: bool
    opened: int
    line: int


class _Parts:
    """A word being read."""

    def __init__(self, line: int) -> None:
        self.line, self.chunks, self.kinds, self.quoted = line, [], [], False

    def literal(self, text: str) -> None:
        if text:
            self.chunks.append(text)
            self.kinds.append("")

    def quote(self, text: str) -> None:
        self.quoted = True
        self.literal(text)

    def expansion(self, text: str, kind: str) -> None:
        self.chunks.append(text)
        self.kinds.append(kind)

    def word(self) -> Word:
        hidden = self.kinds[0] if len(self.kinds) == 1 else ""
        return Word("".join(self.chunks), self.line, self.quoted, hidden, any(self.kinds))


class ShLexer:
    """POSIX shell, and the rules of a block whose language is not known."""

    ESCAPE = "\\"
    #: The escape before a line break joins the two halves of a word.
    JOINS = True
    CONTINUATIONS: tuple[str, ...] = ("`\n", "^\n")
    BLANK = " \t\r"
    ENDS = " \t\r\n|&;()<>"
    TOKENS: tuple[tuple[str, str], ...] = (
        ("\n", "_newline"), ("#", "_comment"), ("||", "_separator"), ("&&", "_separator"),
        ("|", "_pipe"), (";", "_separator"), ("&", "_separator"), ("((", "_arithmetic"), ("(", "_separator"),
        (")", "_separator"), ("<<<", "_here_string"), ("<<-", "_here_document"), ("<<", "_here_document"),
        ("<", "_input"), (">", "_output"),
    )  # fmt: skip
    PARTS: tuple[tuple[str, str], ...] = (("'", "_single"), ('"', "_double"), ("$", "_expansion"), ("`", "_back_tick"))
    INSIDE: tuple[tuple[str, str], ...] = (("\\", "_quoted_escape"), ("$", "_expansion"), ("`", "_back_tick"))
    #: What an arithmetic command `(( … ))` cannot hold, and so marks two
    #: parentheses that are something else. Empty in a shell that has none.
    NOT_ARITHMETIC = "'\"`"
    EXPANSIONS: tuple[tuple[re.Pattern[str], str], ...] = (
        (re.compile(r"\$\{[^}\n]*\}"), "a variable"),
        (re.compile(r"\$(?:[A-Za-z_]\w*|[0-9@*#?!$-])"), "a variable"),
    )
    OUTPUT = re.compile(r">{1,2}[&|]?")

    def __init__(self, text: str, first_line: int = 1) -> None:
        self.text, self.pos, self.first_line = text, 0, first_line
        self.commands: list[Command] = []
        self.comments: list[Comment] = []
        self.current: Command | None = None
        self.pending: list[_Here] = []
        self.closers: list[str] = []
        #: The subshells open inside each substitution being read.
        self.subshells: list[int] = []
        self.piped = False
        self.word_end = -1
        #: Where the last command read whole ended, outside any substitution.
        self.read_to = 0
        #: What ended the command before: its token, whether it stood right
        #: after a word, and where it ended.
        self.after: tuple[str, bool, int] = ("", False, -1)

    def run(self) -> Lexed:
        unread = None
        try:
            self._commands()
            self._bodies()
        except _Unclosed as stop:
            unread = Unread(stop.what, self.line(stop.pos), self.text[self.read_to :])
        else:
            self._end()
        return Lexed(self.commands, self.comments, unread)

    def line(self, pos: int | None = None) -> int:
        return self.first_line + self.text.count("\n", 0, self.pos if pos is None else pos)

    # -- commands ---------------------------------------------------------

    def _commands(self, closer: str = "") -> bool:
        """Read commands up to `closer`, and say whether it was met."""
        while True:
            self._blanks()
            if self.pos >= len(self.text):
                return False
            if closer and self.text.startswith(closer, self.pos) and not (closer == ")" and self.subshells[-1]):
                return True
            self._token()

    def _token(self) -> None:
        for prefix, handler in self.TOKENS:
            if self.text.startswith(prefix, self.pos):
                getattr(self, handler)(prefix)
                return
        self._word()

    def _continuation(self) -> int:
        if self.text.startswith(self.ESCAPE + "\n", self.pos):
            return 2
        if "`" not in self.closers and self.text.startswith(self.CONTINUATIONS, self.pos):
            return 2
        return 0

    def _blanks(self) -> None:
        while self.pos < len(self.text):
            if self.text[self.pos] in self.BLANK:
                self.pos += 1
            elif self._continuation():
                self.pos += 2
            else:
                return

    def _command(self, line: int, start: int = -1) -> Command:
        """The command being read; a new one when `start` is where its first word begins."""
        if self.current is None:
            token, after_a_word, end = self.after
            stdin = Stdin("a pipe", line=line) if self.piped else None
            self.current = Command(line, stdin=stdin, follows=token, glued=after_a_word and start == end)
            self.piped = False
        return self.current

    def _separated(self, token: str) -> None:
        """Note what ends the command being read, before the position moves past it."""
        self.after = (token, self.word_end == self.pos, self.pos + len(token))

    def _end(self) -> None:
        if self.current is not None and (self.current.words or self.current.stdin):
            self.commands.append(self.current)
        self.current = None
        if not self.closers:
            self.read_to = self.pos

    def _newline(self, prefix: str) -> None:
        self._separated(prefix)
        self.pos += 1
        self._bodies()
        self._end()

    def _separator(self, prefix: str) -> None:
        self._separated(prefix)
        self.pos += len(prefix)
        self._end()
        if self.subshells:
            self.subshells[-1] += (prefix == "(") - (prefix == ")")

    def _arithmetic_end(self, opened: int, stops: str) -> int:
        """Where the arithmetic whose `((` is at `opened` ends, or -1 when it is none.

        Parentheses are counted, to any depth, and the expression ends on the
        `))` met at depth zero. A lone `)` there, a character of `stops` or
        the end of the region mean two parentheses that are not arithmetic:
        `((a) | (b))` is two subshells. So do two parentheses that hold a
        `curl`: a shell without arithmetic runs what they hold.
        """
        depth, pos = 0, opened + 2
        while pos < len(self.text) and self.text[pos] not in stops:
            char = self.text[pos]
            if char == ")" and depth == 0:
                held = self.text[opened + 2 : pos].split()
                return pos + 2 if self.text.startswith("))", pos) and not any(map(is_curl, held)) else -1
            depth += (char == "(") - (char == ")")
            pos += 1
        return -1

    def _arithmetic(self, prefix: str) -> None:
        """`(( a << b ))` is one word, and its `<<` a shift, not a here-document."""
        end = self._arithmetic_end(self.pos, self.NOT_ARITHMETIC)
        if end < 0:
            self._separator(prefix[:1])
            return
        line = self.line()
        self._command(line).words.append(Word(self.text[self.pos : end], line))
        self.pos = self.word_end = end

    def _pipe(self, prefix: str) -> None:
        self._separated(prefix)
        self.pos += 1
        self._end()
        self.piped = True

    def _comment(self, prefix: str) -> None:
        end = self.text.find("\n", self.pos)
        end = len(self.text) if end < 0 else end
        self.comments.append(Comment(self.line(), self.text[self.pos + len(prefix) : end].strip()))
        self.pos = end

    # -- redirections -----------------------------------------------------

    def _target(self) -> Word:
        self._blanks()
        return self._read_word()

    def _here_document(self, prefix: str) -> None:
        opened, line = self.pos, self.line()
        self.pos += len(prefix)
        delimiter = self._target()
        if delimiter.text:
            self.pending.append(_Here(self._command(line), delimiter.text, prefix == "<<-", opened, line))

    def _here_string(self, prefix: str) -> None:
        line = self.line()
        self.pos += len(prefix)
        word = self._target()
        self._command(line).stdin = Stdin(word.hidden or "a here-document", word.text, word.line)

    def _input(self, _prefix: str) -> None:
        line = self.line()
        self.pos += 1
        self._redirected(self._target(), line, Stdin("a file", line=line))

    def _output(self, _prefix: str) -> None:
        line = self.line()
        if self.current and self.current.words and self.word_end == self.pos and self.current.words[-1].text.isdigit():
            self.current.words.pop()
        self.pos = self.OUTPUT.match(self.text, self.pos).end()
        self._redirected(self._target(), line, None)

    def _redirected(self, target: Word, line: int, stdin: Stdin | None) -> None:
        """A prompt such as `PS C:\\>` or `>` ends in a redirection sign: what
        follows it is then the command, and no file is named `curl`."""
        command = self._command(line)
        if is_curl(target.text):
            command.words.append(target)
        elif stdin is not None:
            stdin.text = target.text
            command.stdin = stdin

    def _bodies(self) -> None:
        pending, self.pending = self.pending, []
        for here in pending:
            self._body(here)

    def _body(self, here: _Here) -> None:
        start = self.pos
        while self.pos < len(self.text):
            end = self.text.find("\n", self.pos)
            end = len(self.text) if end < 0 else end
            line, body_end = self.text[self.pos : end], self.pos
            self.pos = min(end + 1, len(self.text))
            if (line.lstrip("\t") if here.tabs else line).rstrip() == here.delimiter:
                here.command.stdin = Stdin("a here-document", self.text[start:body_end], here.line)
                return
        raise _Unclosed("here-document", here.opened)

    # -- words ------------------------------------------------------------

    def _read_word(self) -> Word:
        start = self.pos
        word = self._parts().word()
        word.source = self.text[start : self.pos]
        return word

    def _word(self) -> None:
        start = self.pos
        word = self._read_word()
        if word.text or word.quoted:
            self._command(word.line, start).words.append(word)
            self.word_end = self.pos
        elif self.pos == start:
            self.pos += 1

    def _parts(self) -> _Parts:
        parts = _Parts(self.line())
        while self.pos < len(self.text) and not self._ends_word():
            self._part(parts)
        return parts

    def _ends_word(self) -> bool:
        if self.text[self.pos] in self.ENDS:
            return True
        if self.closers and self.text.startswith(self.closers[-1], self.pos):
            return True
        joins = self.JOINS and self.text.startswith(self.ESCAPE + "\n", self.pos)
        return bool(self._continuation()) and not joins

    def _part(self, parts: _Parts) -> None:
        if self.text.startswith(self.ESCAPE, self.pos):
            following = self.text[self.pos + 1 : self.pos + 2]
            parts.literal("" if following == "\n" else following)
            self.pos += 2
        elif not self._handled(self.PARTS, parts):
            parts.literal(self.text[self.pos])
            self.pos += 1

    def _handled(self, table: tuple[tuple[str, str], ...], parts: _Parts) -> bool:
        for prefix, handler in table:
            if self.text.startswith(prefix, self.pos):
                getattr(self, handler)(parts)
                return True
        return False

    def _single(self, parts: _Parts) -> None:
        end = self.text.find("'", self.pos + 1)
        if end < 0:
            raise _Unclosed("quote", self.pos)
        parts.quote(self.text[self.pos + 1 : end])
        self.pos = end + 1

    def _double(self, parts: _Parts) -> None:
        opened = self.pos
        self.pos += 1
        parts.quoted = True
        while self.pos < len(self.text):
            if self._handled(self.INSIDE, parts):
                continue
            self.pos += 1
            if self.text[self.pos - 1] == '"':
                return
            parts.literal(self.text[self.pos - 1])
        raise _Unclosed("quote", opened)

    def _quoted_escape(self, parts: _Parts) -> None:
        following = self.text[self.pos + 1 : self.pos + 2]
        if following and following in '"\\$`\n':
            parts.literal("" if following == "\n" else following)
            self.pos += 2
        else:
            parts.literal(self.ESCAPE)
            self.pos += 1

    def _doubled(self, parts: _Parts) -> None:
        parts.literal('"')
        self.pos += 2

    def _arithmetic_expansion(self, parts: _Parts) -> bool:
        """Read `$(( … ))` whole; a `;` in it makes it a command substitution."""
        if not (self.NOT_ARITHMETIC and self.text.startswith("$((", self.pos)):
            return False
        end = self._arithmetic_end(self.pos + 1, self.NOT_ARITHMETIC + ";")
        if end < 0:
            return False
        parts.expansion(self.text[self.pos : end], "a variable")
        self.pos = end
        return True

    def _expansion(self, parts: _Parts) -> None:
        if self._arithmetic_expansion(parts):
            return
        for pattern, kind in self.EXPANSIONS:
            found = pattern.match(self.text, self.pos)
            if found:
                parts.expansion(found.group(), kind)
                self.pos = found.end()
                return
        self._opening(parts)

    def _opening(self, parts: _Parts) -> None:
        """A `$` that no pattern read whole: `$(`, an open `${`, `$'`, or itself."""
        opened = self.pos
        if self.text.startswith("$(", opened):
            self.pos += 2
            self._substitution(")", opened)
            parts.expansion(self.text[opened : self.pos], "the output of a command")
        elif self.text.startswith("${", opened):
            raise _Unclosed("substitution", opened)
        else:
            parts.literal("" if self.text[opened + 1 : opened + 2] in ("'", '"') else "$")
            self.pos += 1

    def _back_tick(self, parts: _Parts) -> None:
        opened = self.pos
        self.pos += 1
        self._substitution("`", opened)
        parts.expansion(self.text[opened : self.pos], "the output of a command")

    def _substitution(self, closer: str, opened: int) -> None:
        """Read the commands of a substitution into the same list."""
        outer, mark = (self.current, self.piped, self.after), len(self.commands)
        self.current, self.piped, self.after = None, False, ("", False, -1)
        self.closers.append(closer)
        self.subshells.append(0)
        closed = self._commands(closer)
        self._end()
        self.closers.pop()
        self.subshells.pop()
        self.current, self.piped, self.after = outer
        if not closed:
            del self.commands[mark:]
            raise _Unclosed("substitution", opened)
        self.pos += len(closer)


def _legacy(text: str) -> str:
    """A Windows PowerShell 5.1 argument, every quote of which is written `\\"`."""
    return text.replace('\\"', '"') if text.count('"') == text.count('\\"') else text


class PowerShellLexer(ShLexer):
    ESCAPE = "`"
    JOINS = False
    CONTINUATIONS = ()
    NOT_ARITHMETIC = ""
    TOKENS = (
        ("\n", "_newline"), ("<#", "_block_comment"), ("#", "_comment"), ("||", "_separator"),
        ("&&", "_separator"), ("|", "_pipe"), (";", "_separator"), ("&", "_separator"),
        ("(", "_separator"), (")", "_separator"), ("<", "_input"), (">", "_output"),
    )  # fmt: skip
    PARTS = (("@'\n", "_here_single"), ('@"\n', "_here_double"), ("'", "_single"), ('"', "_double"), ("$", "_expansion"))
    INSIDE = (('""', "_doubled"), ('\\"', "_doubled"), ("`", "_quoted_escape"), ("$", "_expansion"))
    EXPANSIONS = (
        (re.compile(r"\$\{[^}\n]*\}"), "a variable"),
        (re.compile(r"\$(?:[A-Za-z_]\w*:)?[A-Za-z_]\w*"), "a variable"),
    )
    SINGLE = re.compile(r"'((?:[^']|'')*)'")

    def _block_comment(self, prefix: str) -> None:
        end = self.text.find("#>", self.pos)
        end = len(self.text) if end < 0 else end
        self.comments.append(Comment(self.line(), self.text[self.pos + len(prefix) : end].strip()))
        self.pos = min(end + 2, len(self.text))

    def _single(self, parts: _Parts) -> None:
        found = self.SINGLE.match(self.text, self.pos)
        if not found:
            raise _Unclosed("quote", self.pos)
        parts.quote(_legacy(found.group(1).replace("''", "'")))
        self.pos = found.end()

    def _quoted_escape(self, parts: _Parts) -> None:
        parts.literal(self.text[self.pos + 1 : self.pos + 2])
        self.pos += 2

    def _here_single(self, parts: _Parts) -> None:
        self._here(parts, "\n'@")

    def _here_double(self, parts: _Parts) -> None:
        self._here(parts, '\n"@')

    def _here(self, parts: _Parts, closer: str) -> None:
        end = self.text.find(closer, self.pos + 2)
        if end < 0:
            raise _Unclosed("quote", self.pos)
        parts.quote(self.text[self.pos + 3 : end])
        self.pos = end + len(closer)


class CmdLexer(ShLexer):
    ESCAPE = "^"
    JOINS = False
    CONTINUATIONS = ()
    NOT_ARITHMETIC = ""
    ENDS = " \t\r\n|&()<>"
    TOKENS = (
        ("\n", "_newline"), ("::", "_label"), ("||", "_separator"), ("&&", "_separator"), ("|", "_pipe"),
        ("&", "_separator"), ("(", "_separator"), (")", "_separator"), ("<", "_input"), (">", "_output"),
    )  # fmt: skip
    PARTS = (('"', "_double"), ("%", "_expansion"))
    INSIDE = (('\\"', "_doubled"), ('""', "_doubled"), ("%", "_expansion"))
    EXPANSIONS = ((re.compile(r"%[A-Za-z_]\w*%"), "a variable"),)
    REM = re.compile(r"@?rem(?=[ \t\n]|$)", re.IGNORECASE)

    def _token(self) -> None:
        """`rem` comments its line out where a command would start, quotes and `&` included."""
        found = self.REM.match(self.text, self.pos) if self.current is None else None
        if found:
            self._comment(found.group())
        else:
            super()._token()

    def _double(self, parts: _Parts) -> None:
        """A quote ends at its line when nothing closes it: cmd.exe carries none over."""
        self.pos += 1
        parts.quoted = True
        while self.pos < len(self.text) and self.text[self.pos] != "\n":
            if self._handled(self.INSIDE, parts):
                continue
            self.pos += 1
            if self.text[self.pos - 1] == '"':
                return
            parts.literal(self.text[self.pos - 1])

    def _opening(self, parts: _Parts) -> None:
        parts.literal(self.text[self.pos])
        self.pos += 1

    def _label(self, prefix: str) -> None:
        """`::` opens a comment where a command would start, and nowhere else."""
        if self.current is None:
            self._comment(prefix)
        else:
            self._word()


POWERSHELL = ("powershell", "ps1", "pwsh")
CMD = ("cmd", "bat", "batch", "dos")
LEXERS: dict[str, type[ShLexer]] = {
    **dict.fromkeys(POWERSHELL, PowerShellLexer),
    **dict.fromkeys(CMD, CmdLexer),
}
#: The fence languages that announce a shell. The empty one is an unlabelled block.
SHELLS = frozenset(("", "sh", "bash", "zsh", "ksh", "shell", "console", "terminal", "shell-session", *POWERSHELL, *CMD))


def lex(text: str, language: str = "", first_line: int = 1) -> Lexed:
    """Read `text` with the rules `language` selects."""
    return LEXERS.get(language, ShLexer)(text.replace("\r\n", "\n"), first_line).run()


# -- the code regions of a page -------------------------------------------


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
