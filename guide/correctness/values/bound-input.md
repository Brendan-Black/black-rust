# Rust: limits

`fs::read`, `read_to_end`, and `read_to_string` take whatever comes. Read through `Read::take(limit + 1)`, and make more
than `limit` bytes an error: `take` alone cuts the input short without a word.

- **`Vec::with_capacity(n)`** with an `n` from the input reserves for a claim. Cap it, or let the vector grow.
- **Recursion** on input overflows the stack, which ends the process and can't be caught. Count the depth, or keep a
  stack of your own. A long chain of `Box`es overflows in `Drop` too.
- **Arithmetic** on lengths from outside: `checked_add`, `usize::try_from`. In release builds `+` wraps, and `as`
  truncates in all of them.
- **Slicing** with an index from outside panics: `get(a..b)`. On a `&str`, so does an index inside a character.
- **Sockets:** `set_read_timeout` limits each read, not the whole exchange, so check a deadline in the loop as well.

`cargo black check` lists reads without a limit ([README](../../../README.md#unbounded-reads)).
