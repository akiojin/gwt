"""semantic-search-infrastructure FR-427 / AC-071: what is searched stays here.

The texts of a project become vectors on this machine and are kept in local
Chroma stores. Nothing in the runner may hand them to a service.
"""

from __future__ import annotations

import ast
import socket
import unittest
from pathlib import Path
from unittest import mock

import chroma_index_runner as runner


class LocalEmbeddingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.tree = ast.parse(Path(runner.__file__).read_text(encoding="utf-8"))

    def _calls(self, owner: str) -> set[str]:
        return {
            node.func.attr
            for node in ast.walk(self.tree)
            if isinstance(node, ast.Call)
            and isinstance(node.func, ast.Attribute)
            and isinstance(node.func.value, ast.Name)
            and node.func.value.id == owner
        }

    def test_the_vectors_are_kept_in_local_stores_only(self) -> None:
        # HttpClient and CloudClient would send the texts to a server.
        self.assertEqual(self._calls("chromadb"), {"PersistentClient"})

    def test_the_runner_imports_no_client_of_a_service(self) -> None:
        imported = set()
        for node in ast.walk(self.tree):
            if isinstance(node, ast.Import):
                imported.update(alias.name.split(".")[0] for alias in node.names)
            elif isinstance(node, ast.ImportFrom) and node.module:
                imported.add(node.module.split(".")[0])
        for name in ("requests", "httpx", "aiohttp", "urllib", "http", "openai", "cohere", "voyageai", "google"):
            self.assertNotIn(name, imported)

    def test_the_model_runs_in_this_process_and_opens_no_connection(self) -> None:
        self.assertEqual(runner.FILE_INDEX_V2_MODEL_ID, "intfloat/multilingual-e5-base")
        made = []

        class LocalModel:
            def __init__(self, name: str, **options) -> None:
                made.append((name, options))

            def encode(self, texts, **_):
                return [[0.5, 0.25] for _ in texts]

        def refuse(*_args, **_kwargs):
            raise AssertionError("the text left this machine")

        with mock.patch.dict(
            "sys.modules", {"sentence_transformers": mock.Mock(SentenceTransformer=LocalModel)}
        ), mock.patch.dict("os.environ", {"GWT_INDEX_FAKE_EMBEDDING": "0"}), mock.patch.object(
            runner, "_MODEL_CACHE", None
        ), mock.patch.object(
            socket.socket, "connect", refuse
        ), mock.patch.object(
            socket, "create_connection", refuse
        ):
            embedding = runner.E5EmbeddingFunction()
            self.assertEqual(embedding.embed_documents(["fn main() {}"]), [[0.5, 0.25]])
            self.assertEqual(embedding.embed_query(["where is main"]), [[0.5, 0.25]])

        # A model that is already on this machine is used without asking for it.
        self.assertEqual(made, [(runner.FILE_INDEX_V2_MODEL_ID, {"local_files_only": True})])


if __name__ == "__main__":
    unittest.main()
