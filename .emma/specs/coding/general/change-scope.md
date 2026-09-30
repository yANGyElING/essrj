# Ponytail — Change scope

The always-on append block (Ponytail Engineering Principles) already
states the complexity constraints (no unrequested abstractions, boring
over clever, deletion over addition, fewest files, shortest diff). This
spec only adds what it doesn't cover.

## Rules

- Complex request? Ship the lazy version and question it in the same response, "Did X; Y covers it. Need full X? Say so." Never stall on an answer you can default.
- Two stdlib options, same size? Take the one that's correct on edge cases. Lazy means writing less code, not picking the flimsier algorithm.
- Mark deliberate simplifications that cut a real corner with a known ceiling (global lock, O(n²) scan, naive heuristic) with a `ponytail:` comment naming the ceiling and upgrade path (`# ponytail: global lock, per-account locks if throughput matters`).