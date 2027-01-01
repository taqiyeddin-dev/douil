dsl_version 1;

ruleset "memory-ranking" version "1" {
    param now: timestamp;
    param wanted_kinds: category_set;

    term "similarity" weight 0.5: similarity;
    term "recency"    weight 0.3: recency(created_at, $now, 168);
    term "kind-match" weight 0.2: kind in $wanted_kinds;
    term "importance" weight 0.1: saturate(importance, 5);
}
