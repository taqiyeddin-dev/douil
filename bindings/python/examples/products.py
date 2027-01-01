"""Example: an e-commerce platform re-ranking products for one
user's context. Rules change per user/request without redeploying
code; out-of-stock products are excluded with a stated reason.

Ported from examples/products.rs in the repository root.
"""

import douil


def main():
    schema = (
        douil.Schema.builder()
        .float("relevance")
        .category("category", ["phones", "laptops", "audio", "home"])
        .float("rating")
        .float("price")
        .int("stock")
        .build()
    )
    rules = (
        douil.RuleSet.builder("product-ranking", "2026-12-30.1")
        .param_category_set("interests")
        .param_number("budget")
        .filter("in-stock", douil.gt(douil.field("stock"), douil.constant(0.0)))
        .term("relevance", 0.5, douil.field("relevance"))
        .term(
            "category-match",
            0.25,
            douil.category_match("category", "interests"),
        )
        .term("rating", 0.15, douil.saturate(douil.field("rating"), 5.0))
        .term(
            "within-budget",
            0.1,
            douil.if_then_else(
                douil.le(douil.field("price"), douil.param("budget")),
                douil.constant(1.0),
                douil.constant(0.0),
            ),
        )
        .build()
    )
    plan = douil.Plan.compile(schema, rules)
    ctx = douil.Context(plan)

    rows = [
        {"id": 1, "relevance": 0.91, "category": "phones",
         "rating": 4.7, "price": 299.0, "stock": 12},
        {"id": 2, "relevance": 0.85, "category": "audio",
         "rating": 4.9, "price": 89.0, "stock": 40},
        {"id": 3, "relevance": 0.97, "category": "phones",
         "rating": 4.8, "price": 349.0, "stock": 0},
        {"id": 4, "relevance": 0.70, "category": "laptops",
         "rating": 4.2, "price": 999.0, "stock": 3},
    ]
    params = {"interests": ["phones", "audio"], "budget": 400.0}
    out = ctx.rank_rows(rows, params, k=3, explain=True, rejection_cap=10)

    for item in out.items:
        print(f"product {item.id} score {item.score:.4f}")
        for contribution in item.explanation:
            print(
                f"  {contribution.term:<16} "
                f"contribution {contribution.contribution:.4f}"
            )
    for rejection in out.rejections:
        print(f"excluded product {rejection.id}: {rejection.reason}")
    print(f"stats: {out.stats}")


if __name__ == "__main__":
    main()
