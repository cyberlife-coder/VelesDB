"""VelesDBChatMemory reads a turn the way LangChain's chat memories do.

It used to read only ``input``/``human_input`` and ``output``/``response``,
whatever ``input_key`` and ``output_key`` said: a chain whose prompt input
is ``question`` stored ``'Human: \\nAI: '``. An unknown constructor keyword
was accepted too (the model allows extra fields for its runtime handles).
"""

import tempfile

import pytest
from velesdb_common.testing import require_extra

pytest.importorskip("velesdb")
require_extra("langchain.memory.chat_memory", "dev")


@pytest.fixture
def path():
    with tempfile.TemporaryDirectory(prefix="velesdb_chat_keys_") as tmpdir:
        yield tmpdir


def _history(memory):
    return memory.load_memory_variables({})["history"]


def test_input_key_and_output_key_are_read(path):
    from langchain_velesdb import VelesDBChatMemory

    memory = VelesDBChatMemory(path=path, dimension=4, input_key="question", output_key="answer")
    memory.save_context({"question": "q", "context": "ignored"}, {"answer": "a", "sources": []})

    assert _history(memory) == "Human: q\nAI: a"


def test_a_single_key_is_the_turn_without_naming_it(path):
    from langchain_velesdb import VelesDBChatMemory

    memory = VelesDBChatMemory(path=path, dimension=4)
    memory.save_context({"question": "q"}, {"answer": "a"})

    assert _history(memory) == "Human: q\nAI: a"


def test_the_default_keys_still_work(path):
    from langchain_velesdb import VelesDBChatMemory

    memory = VelesDBChatMemory(path=path, dimension=4)
    memory.save_context({"input": "Hi", "history": "old"}, {"output": "Hello!"})

    assert _history(memory) == "Human: Hi\nAI: Hello!"


@pytest.mark.parametrize(
    "inputs,outputs,match",
    [
        ({"question": "q", "context": "c"}, {"answer": "a"}, "input"),
        ({"input": "q"}, {"answer": "a", "sources": "s"}, "output"),
        ({}, {"output": "a"}, "input"),
    ],
)
def test_a_turn_whose_keys_cannot_be_resolved_is_refused(path, inputs, outputs, match):
    from langchain_velesdb import VelesDBChatMemory

    memory = VelesDBChatMemory(path=path, dimension=4)
    with pytest.raises(ValueError, match=match):
        memory.save_context(inputs, outputs)

    assert _history(memory) == ""


@pytest.mark.parametrize(
    "keys,inputs,outputs,missing",
    [
        ({"input_key": "question"}, {"input": "q"}, {"output": "a"}, "question"),
        ({"output_key": "answer"}, {"input": "q"}, {"output": "a"}, "answer"),
    ],
)
def test_a_named_key_that_is_absent_is_refused_by_name(path, keys, inputs, outputs, missing):
    from langchain_velesdb import VelesDBChatMemory

    memory = VelesDBChatMemory(path=path, dimension=4, **keys)
    with pytest.raises(ValueError, match=repr(missing)):
        memory.save_context(inputs, outputs)

    assert _history(memory) == ""


def test_an_unknown_constructor_keyword_is_refused(path):
    from langchain_velesdb import VelesDBChatMemory

    with pytest.raises(TypeError, match="'bogus'"):
        VelesDBChatMemory(path=path, dimension=4, bogus=1)


def test_the_framework_fields_are_still_accepted(path):
    from langchain_velesdb import VelesDBChatMemory

    memory = VelesDBChatMemory(
        path=path, dimension=4, memory_key="chat", return_messages=True,
        human_prefix="U", ai_prefix="B", input_key="i", output_key="o",
    )

    assert memory.memory_variables == ["chat"]
