"""A REST traversal answer is read strictly, or refused with a RuntimeError.

Before (review r2 L4): a 200 whose body was not JSON (a proxy's HTML page)
escaped as the raw ``JSONDecodeError`` of ``requests``, and ``target_id`` /
``depth`` went through ``int()``: ``True`` became node 1, ``2.9`` node 2 and
``"-5"`` node -5. The server sends a ``u64`` id as a string of digits and a
depth as a non-negative integer; anything else is not a traversal answer.
"""

from __future__ import annotations

import json
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

import pytest

from velesdb_common.graph import parse_graph_traverse_results, traverse_graph_rest
from velesdb_common.testing import require_extra

requests = require_extra("requests", "rest")


def _response(status: int, content: bytes) -> "requests.Response":
    """A real ``requests.Response`` carrying ``content``."""
    response = requests.Response()
    response.status_code = status
    response._content = content  # pylint: disable=protected-access
    response.encoding = "utf-8"
    return response


def _answer(*results: dict) -> "requests.Response":
    return _response(200, json.dumps({"results": list(results)}).encode())


@pytest.mark.parametrize(
    "content", [b"<html>oops</html>", b"", b"{not json"], ids=["html", "empty", "broken"]
)
def test_a_200_that_is_not_json_raises_a_runtime_error(content):
    with pytest.raises(RuntimeError, match="not a traversal response") as failure:
        parse_graph_traverse_results(_response(200, content))

    assert content.decode()[:20] in str(failure.value)


@pytest.mark.parametrize(
    "target_id",
    [True, False, 2.9, 2.0, "2.9", -5, "-5", "+5", " 5", "five", "٥", 2**64, None, []],
    ids=[
        "true", "false", "fraction", "float", "fraction-text", "negative",
        "negative-text", "signed-text", "spaced-text", "word", "arabic-digit",
        "over-u64", "null", "list",
    ],
)
def test_a_target_id_that_is_not_a_u64_is_refused(target_id):
    with pytest.raises(RuntimeError, match="not a traversal response"):
        parse_graph_traverse_results(_answer({"target_id": target_id, "depth": 1}))


@pytest.mark.parametrize(
    "depth", [True, 1.7, 1.0, -1, "1", None], ids=["true", "fraction", "float", "negative", "text", "null"]
)
def test_a_depth_that_is_not_a_hop_count_is_refused(depth):
    with pytest.raises(RuntimeError, match="not a traversal response"):
        parse_graph_traverse_results(_answer({"target_id": "2", "depth": depth}))


def test_the_ids_the_server_sends_are_read():
    answer = _answer(
        {"target_id": "18446744073709551615", "depth": 1},
        {"target_id": 7, "depth": 0},
        {"target_id": "0", "depth": 3},
    )

    assert parse_graph_traverse_results(answer) == [(2**64 - 1, 1), (7, 0), (0, 3)]


class _Html(BaseHTTPRequestHandler):
    def do_POST(self):  # noqa: N802 - the http.server hook name
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(b"<html>gateway</html>")

    def log_message(self, *args):
        pass


@pytest.fixture
def html_server():
    server = HTTPServer(("127.0.0.1", 0), _Html)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()
    server.server_close()
    thread.join()


def test_a_server_that_answers_html_raises_a_runtime_error(html_server):
    with pytest.raises(RuntimeError, match="gateway"):
        traverse_graph_rest(html_server, "docs", 1, max_depth=2, expand_k=2)
