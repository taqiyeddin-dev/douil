ruleset "illustration" version "1" {
    param now: timestamp;
    param floor: number;

    filter "active": active;
    filter "known-price": not is_missing(price);
    filter "not-archived": kind != "archive";
    filter "sane": price >= $floor and (rating >= 3 or verified);

    term "value"  weight 0.4: clamp(rating, 0, 5) * saturate(abs(delta), 2);
    term "fresh"  weight 0.3: decay(age_hours, 48);
    term "capped" weight 0.2: min(score_a, max(score_b, 0.25));
    term "boost"  weight 0.1: if kind == "document" then 1 else 0;
}
