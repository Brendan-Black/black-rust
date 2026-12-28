# Rust: don't swallow errors

The swallows Rust allows: `let _ = result;`, `result.ok();`, `if let Ok(x) = result { ... }` with no else,
`.unwrap_or_default()` on an I/O or parse result. Propagate with `?` instead, adding context where the caller can't
see it: `.map_err(|e| Error::Sync { order, warehouse, source: e })`, or `anyhow`'s `.context(...)` in a binary.

Some errors are right to drop, such as a failure to delete a temporary file. Write every one of those the same way, so
that searching for `let_underscore_must_use` finds them all, each with its reason:

```rust
#[expect(clippy::let_underscore_must_use, reason = "a failed send only means the receiver is gone, which is how shutdown works")]
let _ = sender.send(event);
```

`drop(sender.send(event))` and `match sender.send(event) { Ok(()) | Err(_) => {} }` do the same thing where neither the
lint nor the search sees it, so `cargo black check` rejects both, with or without a comment beside them. It
passes over a few calls that never return a `Result`, such as `drop(child.stdin.take())`
([README](../../../README.md#discarded-results)).

`unused_must_use` is `forbid` (correctness), so an ignored `Result` can't be `#[allow]`ed. Handle it or bind it.
