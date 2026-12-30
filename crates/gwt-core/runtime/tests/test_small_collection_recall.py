"""Asking for every record must return every record.

The approximate graph can lose its way to a record after an update of a small
collection. A search that asked for all of them then showed the rest as if the
missing one did not exist.
"""

import chroma_index_runner as runner


class LossyCollection:
    """A collection whose graph no longer reaches some of its records."""

    def __init__(self, texts, reachable):
        self.texts = texts
        self.reachable = reachable
        self.reads = 0

    def count(self):
        return len(self.texts)

    def query(self, n_results, include, query_embeddings=None, query_texts=None, **filters):
        ids = [i for i in self.reachable if i in filters.get("ids", self.texts)][:n_results]
        return {
            "ids": [ids],
            "metadatas": [[{"title": i} for i in ids]],
            "documents": [[self.texts[i] for i in ids]],
            "distances": [[0.5 for _ in ids]],
        }

    def get(self, include, ids=None):
        self.reads += 1
        ids = list(ids or self.texts)
        vectors = runner._FakeEmbeddingModel().encode([self.texts[i] for i in ids])
        return {
            "ids": ids,
            "metadatas": [{"title": i} for i in ids],
            "documents": [self.texts[i] for i in ids],
            "embeddings": vectors,
        }


TEXTS = {"old": "answer in Japanese", "new": "answer in English", "note": "lesson"}


def search(collection, n_results, **filters):
    vector = runner._FakeEmbeddingModel().encode([TEXTS["new"]])[0]
    return runner._search_collection_v2(
        collection, "language", n_results, query_embedding=vector, **filters)


def test_a_record_the_graph_lost_is_still_found():
    hits = search(LossyCollection(TEXTS, ["old", "note"]), 50)
    assert {hit["id"] for hit in hits} == set(TEXTS)
    assert hits[0]["id"] == "new" and abs(hits[0]["distance"]) < 1e-6
    assert hits[0]["metadata"] == {"title": "new"}
    assert hits[0]["document"] == TEXTS["new"]


def test_a_complete_or_narrower_answer_is_not_read_again():
    for collection, n_results, filters in (
        (LossyCollection(TEXTS, list(TEXTS)), 50, {}),
        (LossyCollection(TEXTS, ["old", "note"]), 2, {}),
        (LossyCollection(TEXTS, ["old"]), 50, {"ids": ["old", "new"]}),
    ):
        search(collection, n_results, **filters)
        assert collection.reads == 0
