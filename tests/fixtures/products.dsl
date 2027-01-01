dsl_version 1;

ruleset "product-ranking" version "2026-12-30.1" {
    param interests: category_set;
    param budget: number;

    filter "in-stock": stock > 0;

    term "relevance"      weight 0.5:  relevance;
    term "category-match" weight 0.25: category in $interests;
    term "rating"         weight 0.15: saturate(rating, 5);
    term "within-budget"  weight 0.1:  if price <= $budget then 1 else 0;
}
