# Rust: test what you promise

- **A `#[cfg(test)] mod tests` child module sees the parent's private items.** That is convenient for setup, not a
  licence to assert on private fields or call private helpers. Assert through the functions callers use.
- **Integration tests in `tests/` see only `pub` items**, the same view a caller has. Don't make something `pub` for
  them.
- **Don't compare `Debug` output** (`format!("{:?}", x)`): it is [debug output](../values/debug-strings.md). Compare
  the value, or the fields.
- **`HashMap` and `HashSet` iterate in a random order** each run. Compare as sets, or sort first.
