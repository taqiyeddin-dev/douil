dsl_version 1;

ruleset "file-ranking" version "1" {
    param now: timestamp;
    param wanted_kinds: category_set;

    term "name-match" weight 0.6:  name_match;
    term "kind-match" weight 0.2:  kind in $wanted_kinds;
    term "recency"    weight 0.15: recency(modified_at, $now, 720);
    term "size"       weight -0.05: saturate(log1p(size_bytes), 10);
}
