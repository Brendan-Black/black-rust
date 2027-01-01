# Black for Rust

What Rust adds to the [black style guide](https://github.com/Brendan-Black/black) (`~/github/black/INDEX.md`). Each
file here sits at the same path as the rule it adds to; read it alongside that rule, only when the rule is in play.
A rule with no file here applies as written, and a file whose rule is Rust's own says so.

| File | Adds |
|---|---|
| [philosophy/package-oriented](philosophy/package-oriented.md) | a repository per crate, referenced by git tag |
| [conventions/design/seams](conventions/design/seams.md) | traits; generics vs `dyn` |
| [conventions/design/least-interface](conventions/design/least-interface.md) | `&str`, `&[T]`, `impl AsRef<Path>`; the identity example |
| [conventions/design/no-chained-interfaces](conventions/design/no-chained-interfaces.md) | supertraits |
| [conventions/design/restrictive-defaults](conventions/design/restrictive-defaults.md) | private and immutable already; `pub(crate)`, sealed traits, `#[non_exhaustive]` |
| [conventions/design/constructor-injection](conventions/design/constructor-injection.md) | `new(dep)` or a parameter; no global statics for dependencies |
| [conventions/values/bytes-not-text](conventions/values/bytes-not-text.md) | paths and file contents stay bytes; lossy conversion is for display (a rule of Rust's own) |
| [conventions/values/nulls](conventions/values/nulls.md) | no null: `Option` everywhere; `Option<Option<T>>` |
| [conventions/values/magic-strings](conventions/values/magic-strings.md) | enums, `const` in a module |
| [conventions/values/typed-strings](conventions/values/typed-strings.md) | a newtype with a private field, `FromStr`, serde `try_from` |
| [conventions/values/trusted-path](conventions/values/trusted-path.md) | `pub(crate) fn trusted`, not `unsafe` |
| [conventions/values/debug-strings](conventions/values/debug-strings.md) | `Debug` is debug output; `Display` only for small wrappers and errors |
| [correctness/values/secrets-in-logs](correctness/values/secrets-in-logs.md) | derived `Debug` prints every field |
| [correctness/values/no-markup-from-strings](correctness/values/no-markup-from-strings.md) | `format!` is concatenation; `Command::arg`; one writer for the terminal |
| [correctness/errors/dont-swallow](correctness/errors/dont-swallow.md) | `let _ =`, `.ok()`, `if let Ok`; `?` with context; one form for an error dropped on purpose |
| [conventions/errors/expected-failures](conventions/errors/expected-failures.md) | enums and `Result`; panics are for bugs |
| [conventions/errors/messages-for-debuggers](conventions/errors/messages-for-debuggers.md) | `expect("why")`, not `unwrap()` |
| [conventions/errors/messages-for-callers](conventions/errors/messages-for-callers.md) | `ErrorCode` enum |
| [correctness/errors/nothing-half-done](correctness/errors/nothing-half-done.md) | write a temporary file, then `fs::rename`; flush the directory too; permissions, `hard_link`, and why `Drop` isn't enough |
| [correctness/errors/look-again](correctness/errors/look-again.md) | `try_exists`, `create_new`; ask the handle, not the path |
| [correctness/values/bound-input](correctness/values/bound-input.md) | `Read::take`, checked arithmetic, recursion, `get` |
| [correctness/values/compare-identity](correctness/values/compare-identity.md) | device and inode; `canonicalize`; `to_lowercase` |
| [correctness/values/monotonic-time](correctness/values/monotonic-time.md) | `Instant`, not `SystemTime` |
| [correctness/values/memory-safety](correctness/values/memory-safety.md) | `unsafe` only for `std::arch`; `#[target_feature]`, one `#[expect]` at the call; a trait as the seam |
| [conventions/testing/self-contained](conventions/testing/self-contained.md) | no `thread::sleep`, tests run in parallel, `set_var` |
| [conventions/testing/substantive](conventions/testing/substantive.md) | `cargo test` hides a skip: fail unless an environment variable allows it, and show it |
| [conventions/testing/pseudos](conventions/testing/pseudos.md) | a pseudo behind a trait |
| [conventions/testing/promises](conventions/testing/promises.md) | a `#[cfg(test)]` child module sees private items; assert through the API anyway |

## Tools that hold the line

`cargo black check` (see [the README](../README.md)) runs all of these; the editor shows those of rustc and Clippy
through rust-analyzer with `check.command = "clippy"`.

| Rule | Tool |
|---|---|
| Layout | rustfmt, with [`rustfmt.toml`](../standards/rustfmt.toml): tabs (2 wide), 160 columns |
| Compiler and Clippy warnings | rustc and Clippy defaults, plus [`lints.toml`](../standards/lints.toml), with `-D warnings` |
| Don't swallow errors (correctness) | `unused_must_use = "forbid"`: an ignored `Result` is an error no `#[allow]` lifts; Clippy's `let_underscore_must_use`; `cargo black check`: `drop(call())` and a `match` that does nothing with a `Result` are errors ([README](../README.md#discarded-results)) |
| A reason for every lint relaxed | Clippy's `allow_attributes_without_reason` |
| Messages for the person debugging | Clippy's `unwrap_used` (tests may unwrap) |
| Memory safety doesn't rest on people | `unsafe_code`, with `#[expect]` and a reason where it uses the hardware |
| One writer for the terminal | `cargo black check`: `println!` and its kin in non-test code, without a `// may print: ` reason, are errors; the editor doesn't show them ([README](../README.md#printing)) |
| Everything from outside has a limit | `cargo black check`: a whole file or stream read without `.take(..)` or a `// no limit: ` reason is a warning; `unbounded-reads` changes the level ([README](../README.md#unbounded-reads)) |
| Bytes aren't text | `cargo black check`: lossy text turned back into bytes or a path, without a `// lossy: ` reason, is a warning; `lossy-bytes` changes the level ([README](../README.md#lossy-bytes)) |
| No null across boundaries | The language: there is no null |
| Exhaustive handling of outcomes | The compiler: `match` on an enum |
| Name magic strings | `cargo black check`: a string or byte string value written twice in a package's non-test code is an error, and so is a constant defined twice with one name and value; one that several packages of a workspace define is a warning; `magic-strings`, `magic-strings-across-packages`, `magic-strings-elsewhere`, `magic-strings-whitespace` and `magic-strings-proximity` change that ([README](../README.md#magic-strings)) |
