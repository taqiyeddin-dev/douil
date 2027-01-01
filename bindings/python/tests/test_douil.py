"""Tests for the douil Python SDK.

Run with the standard library only:

    python -m unittest discover -s tests -v
"""

import array
import math
import struct
import threading
import unittest

import douil


def score_bits(score):
    return struct.unpack("<Q", struct.pack("<d", score))[0]


def shop_plan():
    schema = (
        douil.Schema.builder()
        .float("similarity")
        .int("stock")
        .category("cat", ["books", "tech", "home"])
        .timestamp("created")
        .build()
    )
    rules = (
        douil.RuleSet.builder("shop", "1")
        .param_timestamp("now")
        .param_category_set("interests")
        .filter("in-stock", douil.gt(douil.field("stock"), douil.constant(0.0)))
        .term("similarity", 0.5, douil.field("similarity"))
        .term("recency", 0.3, douil.recency("created", "now", 168.0))
        .term("match", 0.2, douil.category_match("cat", "interests"))
        .build()
    )
    return douil.Plan.compile(schema, rules)


SHOP_COLUMNS = {
    "similarity": [0.9, 0.5, 0.99],
    "stock": [5, 5, 0],
    "cat": ["tech", "books", "tech"],
    "created": [1700000000000, 1699900000000, 1700000000000],
}
SHOP_PARAMS = {"now": 1700000000000, "interests": ["tech"]}


class TestBuilderExample(unittest.TestCase):
    """The example from PYTHON_SDK_DESIGN.md, verbatim in shape."""

    def test_design_example(self):
        plan = shop_plan()
        self.assertEqual(plan.rule_name, "shop")
        self.assertEqual(plan.rule_version, "1")
        self.assertFalse(plan.fast_math)
        self.assertGreater(plan.cost_estimate, 0)
        ctx = douil.Context(plan)
        out = ctx.rank_columns(
            ids=[1, 2, 3],
            columns=SHOP_COLUMNS,
            params=SHOP_PARAMS,
            k=2,
            explain=True,
            rejection_cap=10,
        )
        self.assertEqual([item.id for item in out.items], [1, 2])
        self.assertEqual(out.rule_name, "shop")
        self.assertEqual(out.rule_version, "1")
        self.assertEqual(out.schema_fingerprint, plan.schema_fingerprint)
        self.assertFalse(out.fast_math)
        self.assertEqual(out.stats.candidates, 3)
        self.assertEqual(out.stats.eligible, 2)
        self.assertEqual(out.stats.excluded, 1)
        # Explanation contributions sum to the score bitwise.
        for item in out.items:
            total = 0.0
            for contribution in item.explanation:
                total += contribution.contribution
            self.assertEqual(score_bits(total), score_bits(item.score))
        self.assertEqual(
            [c.term for c in out.items[0].explanation],
            ["similarity", "recency", "match"],
        )
        self.assertEqual(len(out.rejections), 1)
        self.assertEqual(out.rejections[0].id, 3)
        self.assertIn("in-stock", out.rejections[0].reason)

    def test_explain_off(self):
        ctx = douil.Context(shop_plan())
        out = ctx.rank_columns([1, 2, 3], SHOP_COLUMNS, SHOP_PARAMS, k=2)
        self.assertIsNone(out.items[0].explanation)
        self.assertEqual(out.rejections, [])


class TestJsonRoundTrip(unittest.TestCase):
    def test_schema_and_rules_round_trip(self):
        schema = (
            douil.Schema.builder()
            .float("similarity")
            .category("kind", ["memory", "note"])
            .build()
        )
        schema2 = douil.Schema.from_json(schema.to_json())
        self.assertEqual(schema.fingerprint(), schema2.fingerprint())
        self.assertEqual(schema2.field_names, ["similarity", "kind"])

        rules = (
            douil.RuleSet.builder("demo", "1")
            .term("similarity", 1.0, douil.field("similarity"))
            .build()
        )
        rules2 = douil.RuleSet.from_json(rules.to_json())
        self.assertEqual(rules2.name, "demo")
        self.assertEqual(rules2.version, "1")
        self.assertEqual(rules.to_json(), rules2.to_json())

        plan = douil.Plan.compile(schema2, rules2)
        out = douil.Context(plan).rank_columns(
            [1, 2], {"similarity": [0.25, 0.75], "kind": ["memory", "note"]}, k=2
        )
        self.assertEqual([item.id for item in out.items], [2, 1])

    def test_invalid_json_error_code(self):
        with self.assertRaises(douil.DouilError) as caught:
            douil.Schema.from_json("{not json")
        self.assertEqual(caught.exception.code, "invalid_json")


class TestCategoriesAndMissing(unittest.TestCase):
    def test_category_labels_and_codes_agree(self):
        ctx = douil.Context(shop_plan())
        by_label = ctx.rank_columns([1, 2, 3], SHOP_COLUMNS, SHOP_PARAMS, k=3)
        coded = dict(SHOP_COLUMNS)
        coded["cat"] = [1, 0, 1]
        by_code = ctx.rank_columns([1, 2, 3], coded, SHOP_PARAMS, k=3)
        self.assertEqual(
            [(i.id, score_bits(i.score)) for i in by_label.items],
            [(i.id, score_bits(i.score)) for i in by_code.items],
        )

    def test_unknown_category_label_names_field_and_label(self):
        ctx = douil.Context(shop_plan())
        columns = dict(SHOP_COLUMNS)
        columns["cat"] = ["tech", "garden", "tech"]
        with self.assertRaises(ValueError) as caught:
            ctx.rank_columns([1, 2, 3], columns, SHOP_PARAMS, k=3)
        self.assertIn("garden", str(caught.exception))
        self.assertIn("cat", str(caught.exception))

    def test_missing_none(self):
        schema = douil.Schema.builder().float("a").float("b").build()
        rules = (
            douil.RuleSet.builder("missing", "1")
            .term("a", 1.0, douil.field("a"))
            .term("b", 1.0, douil.field("b"))
            .build()
        )
        ctx = douil.Context(douil.Plan.compile(schema, rules))
        out = ctx.rank_columns(
            [1, 2, 3],
            {"a": [0.5, None, float("nan")], "b": [0.5, 0.25, 0.25]},
            k=3,
            explain=True,
        )
        # Missing and NaN both score as zero for the term and are
        # counted in stats.
        self.assertEqual(out.stats.missing_values, 2)
        scores = {item.id: item.score for item in out.items}
        self.assertEqual(scores[1], 1.0)
        self.assertEqual(scores[2], 0.25)
        self.assertEqual(scores[3], 0.25)


class TestErrorsAndParams(unittest.TestCase):
    def test_unknown_field_error_code(self):
        schema = douil.Schema.builder().float("a").build()
        rules = (
            douil.RuleSet.builder("bad", "1")
            .term("x", 1.0, douil.field("nope"))
            .build()
        )
        with self.assertRaises(douil.DouilError) as caught:
            douil.Plan.compile(schema, rules)
        self.assertEqual(caught.exception.code, "unknown_field")

    def test_params_contract(self):
        ctx = douil.Context(shop_plan())
        # Missing parameter: core contract error.
        with self.assertRaises(douil.DouilError) as caught:
            ctx.rank_columns([1], {k: v[:1] for k, v in SHOP_COLUMNS.items()},
                             {"now": 1700000000000}, k=1)
        self.assertEqual(caught.exception.code, "invalid_parameters")
        # Unknown parameter: core contract error.
        params = dict(SHOP_PARAMS)
        params["typo"] = 1.0
        with self.assertRaises(douil.DouilError) as caught:
            ctx.rank_columns([1, 2, 3], SHOP_COLUMNS, params, k=1)
        self.assertEqual(caught.exception.code, "invalid_parameters")
        # Wrong Python type for a declared parameter: TypeError.
        params = dict(SHOP_PARAMS)
        params["now"] = "tomorrow"
        with self.assertRaises(TypeError):
            ctx.rank_columns([1, 2, 3], SHOP_COLUMNS, params, k=1)

    def test_column_contract(self):
        ctx = douil.Context(shop_plan())
        columns = dict(SHOP_COLUMNS)
        del columns["stock"]
        with self.assertRaises(ValueError):
            ctx.rank_columns([1, 2, 3], columns, SHOP_PARAMS, k=1)
        columns = dict(SHOP_COLUMNS)
        columns["surprise"] = [1, 2, 3]
        with self.assertRaises(ValueError):
            ctx.rank_columns([1, 2, 3], columns, SHOP_PARAMS, k=1)
        columns = dict(SHOP_COLUMNS)
        columns["similarity"] = ["high", "low", "mid"]
        with self.assertRaises(TypeError):
            ctx.rank_columns([1, 2, 3], columns, SHOP_PARAMS, k=1)


class TestConformance(unittest.TestCase):
    """Exact score bits pinned in the Rust core tests
    (tests/core.rs conformance_vector_v1/v2_exact_bits)."""

    def test_conformance_v1_exact_bits(self):
        schema = douil.Schema.builder().float("a").float("b").build()
        rules = (
            douil.RuleSet.builder("conformance", "v1")
            .term("a", 0.5, douil.field("a"))
            .term("b-decay", 0.3, douil.decay(douil.field("b"), 24.0))
            .term("b-sat", 0.2, douil.saturate(douil.field("b"), 10.0))
            .build()
        )
        ctx = douil.Context(douil.Plan.compile(schema, rules))
        out = ctx.rank_columns(
            [10, 20, 30, 40],
            {"a": [0.9, 0.1, 0.5, 0.5], "b": [0.0, 48.0, 24.0, 24.0]},
            k=4,
        )
        self.assertEqual(
            [(item.id, score_bits(item.score)) for item in out.items],
            [
                (10, 0x3FE8000000000000),
                (30, 0x3FE1515151515152),
                (40, 0x3FE1515151515152),
                (20, 0x3FD297D5A0A97D5A),
            ],
        )

    def test_conformance_v2_exact_bits(self):
        schema = (
            douil.Schema.builder()
            .float("sim")
            .timestamp("created")
            .category("kind", ["a", "b"])
            .float("rating")
            .build()
        )
        rules = (
            douil.RuleSet.builder("conformance", "v2")
            .param_timestamp("now")
            .param_category_set("interests")
            .term("sim", 0.5, douil.field("sim"))
            .term("recency", 0.3, douil.recency("created", "now", 168.0))
            .term("match", 0.2, douil.category_match("kind", "interests"))
            .term(
                "boost",
                0.1,
                douil.if_then_else(
                    douil.ge(douil.field("rating"), douil.constant(4.5)),
                    douil.constant(1.0),
                    douil.constant(0.0),
                ),
            )
            .build()
        )
        ctx = douil.Context(douil.Plan.compile(schema, rules))
        now = 1767225600000
        hour = 3600000
        rows = [
            {"id": 1, "sim": 0.9, "created": now - hour, "kind": "a", "rating": 4.8},
            {"id": 2, "sim": None, "created": now - 168 * hour, "kind": "b", "rating": 3.0},
            {"id": 3, "sim": float("nan"), "created": now + 24 * hour, "kind": "a", "rating": None},
            {"id": 4, "sim": 0.5, "created": None, "kind": None, "rating": 4.5},
        ]
        out = ctx.rank_rows(
            rows,
            {"now": now, "interests": ["a"]},
            k=4,
            explain=True,
            rejection_cap=10,
        )
        self.assertEqual(
            [(item.id, score_bits(item.score)) for item in out.items],
            [
                (1, 0x3FF0C7BD95DC7B5E),
                (3, 0x3FE0000000000000),
                (4, 0x3FD6666666666666),
                (2, 0x3FC3333333333333),
            ],
        )
        self.assertEqual(out.stats.missing_values, 5)
        self.assertEqual(out.stats.eligible, 4)


class TestBufferInput(unittest.TestCase):
    def test_array_buffers(self):
        ctx = douil.Context(shop_plan())
        out = ctx.rank_columns(
            array.array("Q", [1, 2, 3]),
            {
                "similarity": array.array("d", [0.9, 0.5, 0.99]),
                "stock": array.array("q", [5, 5, 0]),
                "cat": array.array("I", [1, 0, 1]),
                "created": array.array(
                    "q", [1700000000000, 1699900000000, 1700000000000]
                ),
            },
            SHOP_PARAMS,
            k=2,
            explain=True,
            rejection_cap=10,
        )
        self.assertEqual([item.id for item in out.items], [1, 2])
        self.assertEqual(out.rejections[0].id, 3)

    def test_float32_and_int32_buffers_convert(self):
        schema = douil.Schema.builder().float("a").int("n").build()
        rules = (
            douil.RuleSet.builder("convert", "1")
            .filter("positive", douil.gt(douil.field("n"), douil.constant(0.0)))
            .term("a", 1.0, douil.field("a"))
            .build()
        )
        ctx = douil.Context(douil.Plan.compile(schema, rules))
        out = ctx.rank_columns(
            array.array("I", [1, 2, 3]),
            {
                "a": array.array("f", [0.5, 0.25, 0.75]),
                "n": array.array("i", [1, 1, 0]),
            },
            k=3,
            explain=True,
            rejection_cap=10,
        )
        self.assertEqual([item.id for item in out.items], [1, 2])
        # float32 0.5 converts exactly to f64 0.5.
        self.assertEqual(out.items[0].score, 0.5)
        self.assertEqual(out.rejections[0].id, 3)

    def test_bool_buffer(self):
        schema = douil.Schema.builder().bool("flag").float("a").build()
        rules = (
            douil.RuleSet.builder("bool", "1")
            .filter("flagged", douil.field("flag"))
            .term("a", 1.0, douil.field("a"))
            .build()
        )
        ctx = douil.Context(douil.Plan.compile(schema, rules))
        # array has no '?' constructor on every platform; bytes
        # expose a 'B' buffer, which converts to bool.
        out = ctx.rank_columns(
            [1, 2, 3],
            {"flag": bytes([1, 0, 1]), "a": [0.1, 0.9, 0.2]},
            k=3,
            explain=True,
            rejection_cap=10,
        )
        self.assertEqual([item.id for item in out.items], [3, 1])
        self.assertEqual(out.rejections[0].id, 2)


class TestRowsAndChunks(unittest.TestCase):
    def test_rows_path(self):
        ctx = douil.Context(shop_plan())
        rows = [
            {"id": 1, "similarity": 0.9, "stock": 5, "cat": "tech",
             "created": 1700000000000},
            {"id": 2, "similarity": 0.5, "stock": 5, "cat": "books",
             "created": 1699900000000},
            {"id": 3, "similarity": 0.99, "stock": 0, "cat": "tech",
             "created": 1700000000000},
        ]
        out = ctx.rank_rows(rows, SHOP_PARAMS, k=2, explain=True, rejection_cap=10)
        self.assertEqual([item.id for item in out.items], [1, 2])
        self.assertEqual(out.rejections[0].id, 3)
        with self.assertRaises(ValueError):
            ctx.rank_rows([{"similarity": 0.5}], SHOP_PARAMS, k=1)
        with self.assertRaises(ValueError):
            ctx.rank_rows([{"id": 1, "surprise": 1}], SHOP_PARAMS, k=1)

    def test_chunked_equals_single_chunk_bitwise(self):
        ctx = douil.Context(shop_plan())
        n = 1000
        ids = list(range(1, n + 1))
        columns = {
            "similarity": [((i * 2654435761) % 1000) / 1000.0 for i in ids],
            "stock": [0 if i % 7 == 0 else 5 for i in ids],
            "cat": [["books", "tech", "home"][i % 3] for i in ids],
            "created": [1700000000000 - (i % 720) * 3600000 for i in ids],
        }
        single = ctx.rank_columns(ids, columns, SHOP_PARAMS, k=20, explain=True)
        chunks = []
        step = 137
        for start in range(0, n, step):
            chunks.append(
                (
                    ids[start:start + step],
                    {name: values[start:start + step]
                     for name, values in columns.items()},
                )
            )
        chunked = ctx.rank_chunks(iter(chunks), SHOP_PARAMS, k=20, explain=True)
        self.assertEqual(
            [(i.id, score_bits(i.score)) for i in single.items],
            [(i.id, score_bits(i.score)) for i in chunked.items],
        )
        self.assertEqual(single.stats.candidates, chunked.stats.candidates)
        self.assertEqual(single.stats.eligible, chunked.stats.eligible)


class TestGilRelease(unittest.TestCase):
    def test_other_thread_progresses_during_rank(self):
        schema = douil.Schema.builder().float("a").float("b").build()
        rules = (
            douil.RuleSet.builder("gil", "1")
            .term("a", 0.5, douil.field("a"))
            .term("b-decay", 0.3, douil.decay(douil.field("b"), 24.0))
            .term("b-sat", 0.2, douil.saturate(douil.field("b"), 10.0))
            .build()
        )
        ctx = douil.Context(douil.Plan.compile(schema, rules))
        n = 250_000
        chunk = (
            array.array("Q", range(n)),
            {
                "a": array.array("d", [0.5]) * n,
                "b": array.array("d", [24.0]) * n,
            },
        )
        counter = [0]
        stop = threading.Event()

        def spin():
            while not stop.is_set():
                counter[0] += 1

        worker = threading.Thread(target=spin, daemon=True)
        worker.start()
        try:
            before = counter[0]
            out = ctx.rank_chunks([chunk] * 40, k=20)
            during = counter[0] - before
        finally:
            stop.set()
            worker.join(timeout=5)
        self.assertEqual(out.stats.candidates, 40 * n)
        # The spinning thread needs the GIL for every increment; it
        # can only advance while ranking has released it.
        self.assertGreater(during, 1000)


class TestExpressionHelpers(unittest.TestCase):
    def test_helper_coverage(self):
        schema = (
            douil.Schema.builder()
            .float("a")
            .float("b")
            .bool("flag")
            .category("kind", ["x", "y"])
            .build()
        )
        rules = (
            douil.RuleSet.builder("helpers", "1")
            .param_number("threshold")
            .filter(
                "gate",
                douil.and_(
                    douil.or_(douil.field("flag"), douil.category_eq("kind", "x")),
                    douil.not_(douil.is_missing("a")),
                ),
            )
            .filter(
                "range",
                douil.and_(
                    douil.ge(douil.field("a"), douil.constant(0.0)),
                    douil.le(douil.field("a"), douil.param("threshold")),
                ),
            )
            .term(
                "mix",
                1.0,
                douil.add(
                    douil.mul(douil.field("a"), douil.constant(0.5)),
                    douil.sub(
                        douil.clamp(douil.abs(douil.neg(douil.field("b"))), 0.0, 1.0),
                        douil.min(douil.field("b"), douil.max(douil.field("a"), douil.constant(0.0))),
                    ),
                ),
            )
            .term("log", 0.1, douil.log1p(douil.field("b")))
            .term(
                "cmp",
                0.1,
                douil.if_then_else(
                    douil.and_(
                        douil.eq(douil.field("a"), douil.field("b")),
                        douil.ne(douil.field("a"), douil.constant(0.0)),
                    ),
                    douil.constant(1.0),
                    douil.if_then_else(
                        douil.lt(douil.field("a"), douil.field("b")),
                        douil.constant(0.5),
                        douil.constant(0.0),
                    ),
                ),
            )
            .build()
        )
        ctx = douil.Context(douil.Plan.compile(schema, rules))
        out = ctx.rank_rows(
            [
                {"id": 1, "a": 0.5, "b": 0.5, "flag": True, "kind": "y"},
                {"id": 2, "a": None, "b": 0.5, "flag": True, "kind": "x"},
                {"id": 3, "a": 2.0, "b": 0.5, "flag": True, "kind": "x"},
            ],
            {"threshold": 1.0},
            k=3,
            explain=True,
            rejection_cap=10,
        )
        self.assertEqual([item.id for item in out.items], [1])
        self.assertTrue(math.isfinite(out.items[0].score))
        self.assertEqual({r.id for r in out.rejections}, {2, 3})


class TestAdversarialReview(unittest.TestCase):
    """Regression tests from the adversarial re-review."""

    def simple_ctx(self):
        schema = douil.Schema.builder().float("sim").bool("flag").build()
        rules = (
            douil.RuleSet.builder("r", "1")
            .term("s", 1.0, douil.field("sim"))
            .build()
        )
        return douil.Context(douil.Plan.compile(schema, rules))

    def test_bool_is_not_a_number_anywhere(self):
        ctx = self.simple_ctx()
        cols = {"sim": [0.9, 0.5], "flag": [True, False]}
        with self.assertRaises(TypeError):
            ctx.rank_columns([1, 2], cols, k=True)
        with self.assertRaises(TypeError):
            ctx.rank_columns([1, 2], cols, rejection_cap=True)
        with self.assertRaises(TypeError):
            douil.constant(True)
        with self.assertRaises(TypeError):
            douil.clamp(douil.field("sim"), True, 2.0)
        with self.assertRaises(TypeError):
            douil.saturate(douil.field("sim"), True)
        with self.assertRaises(TypeError):
            douil.decay(douil.field("sim"), True)
        with self.assertRaises(TypeError):
            douil.recency("sim", "now", True)
        with self.assertRaises(TypeError):
            douil.RuleSet.builder("r", "1").term("s", True, douil.field("sim"))

    def test_bytes_are_not_numeric_columns(self):
        ctx = self.simple_ctx()
        cols = {"sim": [0.9, 0.5], "flag": [True, False]}
        with self.assertRaises(TypeError):
            ctx.rank_columns(b"\x01\x02", cols)
        with self.assertRaises(TypeError):
            ctx.rank_columns([1, 2], {"sim": b"\x01\x02", "flag": [True, False]})
        with self.assertRaises(TypeError):
            ctx.rank_columns([1, 2], {"sim": bytearray(b"\x01\x02"), "flag": [True, False]})

    def test_bool_buffer_is_not_numeric_and_numeric_bool_is_strict(self):
        ctx = self.simple_ctx()
        # A bool-format buffer must not silently become 1.0/0.0 scores.
        # array has no '?' typecode; use a memoryview cast via struct.
        bool_buf = memoryview(struct.pack("??", True, False)).cast("?")
        with self.assertRaises(TypeError):
            ctx.rank_columns([1, 2], {"sim": bool_buf, "flag": [True, False]})
        # Numeric values other than 0/1 must not silently become True.
        with self.assertRaises((TypeError, ValueError)):
            ctx.rank_columns(
                [1, 2],
                {"sim": [0.9, 0.5], "flag": array.array("B", [2, 0])},
            )

    def test_float16_buffer_converts(self):
        ctx = self.simple_ctx()
        half = memoryview(struct.pack("<ee", 0.5, 0.25)).cast("e")
        out = ctx.rank_columns([1, 2], {"sim": half, "flag": [True, False]})
        self.assertEqual(out.items[0].id, 1)
        self.assertAlmostEqual(out.items[0].score, 0.5)

    def test_zero_dimensional_buffer_rejected(self):
        ctx = self.simple_ctx()
        zero_d = memoryview(struct.pack("<d", 0.7)).cast("d", [])
        with self.assertRaises(TypeError):
            ctx.rank_columns([1], {"sim": zero_d, "flag": [True]})


if __name__ == "__main__":
    unittest.main()
