"""VelesDBChatMemory refuses a turn it cannot read instead of storing it empty.

``save_context({"question": "q"}, {"answer": "a"})`` stored two empty
messages: only ``input``/``human_input`` and ``output``/``response`` were
read, and a missing key read as ``""``.
"""

import tempfile

import pytest

pytest.importorskip("velesdb")


@pytest.fixture
def memory():
    from llamaindex_velesdb.memory import VelesDBChatMemory

    with tempfile.TemporaryDirectory(prefix="velesdb_li_chat_keys_") as tmpdir:
        yield VelesDBChatMemory(db_path=tmpdir, dimension=4)


def _history(memory):
    return memory.load_memory_variables({})["history"]


@pytest.mark.parametrize(
    "inputs,outputs",
    [
        ({"input": "q"}, {"output": "a"}),
        ({"human_input": "q"}, {"response": "a"}),
    ],
)
def test_the_keys_it_reads(memory, inputs, outputs):
    memory.save_context(inputs, outputs)

    assert _history(memory) == "Human: q\nAI: a"


@pytest.mark.parametrize(
    "inputs,outputs,side",
    [
        ({"question": "q"}, {"output": "a"}, "inputs"),
        ({"input": "q"}, {"answer": "a"}, "outputs"),
        ({}, {"output": "a"}, "inputs"),
        ({"input": "q", "context": "c"}, {"output": "a"}, "inputs"),
        ({"input": "q", "human_input": "q2"}, {"output": "a"}, "inputs"),
        ({"input": "q"}, {"output": "a", "response": "b"}, "outputs"),
    ],
)
def test_a_turn_it_cannot_read_is_refused_and_nothing_is_stored(memory, inputs, outputs, side):
    with pytest.raises(ValueError, match=side):
        memory.save_context(inputs, outputs)

    assert _history(memory) == ""


def test_the_message_names_the_keys_given_and_read(memory):
    with pytest.raises(ValueError) as refused:
        memory.save_context({"question": "q"}, {"output": "a"})

    message = str(refused.value)
    assert "'question'" in message
    assert "'input'" in message and "'human_input'" in message
