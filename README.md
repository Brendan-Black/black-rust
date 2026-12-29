# black-rust

My Rust standards: the configuration that enforces the [black style guide](https://github.com/Brendan-Black/black) in
a Rust project, `cargo black` to install and check it, and the guide's Rust specifics in [`guide/`](guide/INDEX.md).

## The rules

[`standards/`](standards) holds the canonical files:

- **[`rustfmt.toml`](standards/rustfmt.toml).** Tabs, shown 2 wide (`tab_spaces` is the width rustfmt counts a tab
  as). Lines up to 160. Short things stay on one line up to the full width (`use_small_heuristics = "Max"`), the
  nearest rustfmt gets to the Java profile's one-line blocks.
- **[`lints.toml`](standards/lints.toml).** rustc's and Clippy's defaults, which `check` fails on, plus the guide's
  rules a lint can hold. `unused_must_use` is `forbid`: [don't swallow
  errors](https://github.com/Brendan-Black/black/blob/master/correctness/errors/dont-swallow.md) is a correctness rule,
  and `forbid` is the level no `#[allow]` can lift. `unsafe_code` warns, as memory safety then rests on people: allow
  it in one place, with `#[expect(unsafe_code, reason = "...")]`.
- **[`clippy.toml`](standards/clippy.toml).** Tests may `unwrap()`. That covers `#[test]` functions and `#[cfg(test)]`
  modules, not the helper functions of a file in `tests/`.
- **[`editorconfig`](standards/editorconfig)** and **[`vscode-settings.json`](standards/vscode-settings.json).** The
  editor's side: tabs 2 wide, rust-analyzer formatting, and rust-analyzer checking with Clippy, so the editor warns
  where Clippy fails the build. What `check` finds itself ([magic strings](#magic-strings), [discarded
  results](#discarded-results), [printing](#printing) and the sections after it) the editor doesn't show.

## What rustfmt can't do

**Keep your line breaks.** The Java profile never takes away a line break you put in; rustfmt always lays a statement
out again from scratch, by width, and has no setting to keep a break. How a long call is wrapped is rustfmt's choice,
not yours. `#[rustfmt::skip]` on an item is the only way to keep a layout by hand. Options that would help
(`wrap_comments`, `group_imports`) are nightly-only, so they're left out.

## `cargo black`

```sh
cargo install --git https://github.com/Brendan-Black/black-rust --tag v0.7.0   # or: --path ~/github/rust/black-rust
```

| Command | What it does |
|---|---|
| `cargo black sync` | Writes `rustfmt.toml`, `clippy.toml` and `.editorconfig`, and puts the lints in `Cargo.toml` (`[workspace.lints]` in a workspace, with `lints.workspace = true` in each package). Creates `.vscode/settings.json` if there is none, or lists what to change in an existing one. |
| `cargo black check` | Fails if any of those files differ from the standards, if `cargo fmt` would change anything, if `cargo clippy --all-targets` warns (for each of the project's [targets](#targets), if it lists them), or if a package has a [magic string](#magic-strings), the same constant defined twice, a [result discarded](#discarded-results) without `let _ =`, a [print](#printing), or (by their settings) an [unbounded read](#unbounded-reads) or [lossy text turned back into bytes](#lossy-bytes). For CI and before a commit. |

The standards are compiled into `cargo black`, and `sync` records its version in `Cargo.toml`
(`[package.metadata.black]` or `[workspace.metadata.black]`). `check` refuses to run with a different version, so a
project keeps a fixed set of rules until it syncs with a newer one.

**The files it writes are its own.** `sync` overwrites `rustfmt.toml`, `clippy.toml`, `.editorconfig` and the lints
table, so a project's own lint settings there are replaced. To relax a lint in one place, use `#[expect(lint, reason
= "...")]` on the item (any lint but the `forbid` ones). To change a rule everywhere, change it here and release.

`sync` puts the version right after the last `[package.*]` table (`[workspace.*]` in a workspace, with the workspace's
lints after it), and the lints at the end of `Cargo.toml`, wherever they were before. In a workspace's packages it moves
the `[package.metadata.black...]` tables, with their comments, to the same place. Each table stays with the others under
its key, as TOML linters such as Tombi want, and the output is the same however often `sync` runs; that's what `check`
compares against.

Comments in and around the black tables stay: over a header or a setting, at the end of a line, and after the last key. One
that starts right under a table's last key, with a blank line after it, belongs to that table; one right over a header
belongs to the header. A setting that `sync` doesn't know is removed, but its comments go to what follows it. A table it
doesn't know goes with its comments, as do the lints with the comments in them and right over their headers.

## Targets

rustc and Clippy see only the code that builds for the target they run for: on Linux, a file under `#![cfg(windows)]`
is never looked at. A project with such code lists the targets it is to be checked for, in `[package.metadata.black]`, or in
a workspace's root in `[workspace.metadata.black]`:

```toml
[package.metadata.black]
targets = ["host-tuple", "x86_64-pc-windows-msvc"]
```

`check` then runs Clippy once for each, one after another, and `sync` keeps the setting. What is listed is what is checked:

- **Without the setting**, Clippy runs once, for cargo's default: this machine, or what `CARGO_BUILD_TARGET` or
  `.cargo/config.toml` say.
- **With it**, neither those nor this machine are added. `"host-tuple"`, cargo's own word for it, is this machine, whichever
  it is. A target listed twice, by that word and by its name, is checked once.
- **A target whose standard library isn't installed** fails the check, with the `rustup target add` command that installs
  it; the others are still checked. A name rustc doesn't know, an empty list, or a list in a package of a workspace, which
  Clippy checks as a whole, is an error before anything runs.

Each target's findings follow a line that names it (`clippy for x86_64-pc-windows-msvc:`), and the targets that failed are
named again after the last. A finding in code that several targets share is shown for each of them.

Each target has a folder of its own in `target/`, so going from one to the next rebuilds nothing, but the first check for
each compiles the dependencies again. Nothing is linked or run for a target, so it needs no linker; a dependency whose
build script compiles C may need a compiler for it. The checks below read the source files, whatever `#[cfg(..)]` says
(but for `test`), so they run once and cover every target's code.

rust-analyzer checks for one target, this machine unless `rust-analyzer.cargo.target` names another, so the editor doesn't
show what only another target finds.

## Magic strings

`check` reports every string value that appears in two literals of a package's non-test code, and every place it
appears, by the definition in the guide's [repeated-literal
check](https://github.com/Brendan-Black/black/blob/master/reference/magic-strings-check.md). Name it, with a `const` or
an enum, and the literal appears once. A constant defined twice, with the same name and the same value, is reported too.
Each package is checked on its own, but for [constants repeated across packages](#across-packages).

Only identical values match: `"orderId"` matches `"orderId"` and nothing else, not `"orderid"` or
`"orderIdList"`. Escapes are resolved first, so `"\x41"` matches `"A"`, and `r"a"` matches `"a"`.
Byte strings are checked by the same rules, by their bytes, and shown as `b"tree"`. A byte string never matches a
string: `b"tree"` and `"tree"` are different values, as one can't stand where the other does.

| A repeated value… | Is |
|---|---|
| passed as an argument at least once: `get("id")`, `.args(["--all"])`, `vec!["a"]`, `info!(target: "x", ...)` | an error, by `magic-strings` |
| never an argument: `let`, `return`, `==`, match arms, and a literal in a constructor such as `Some("hard")` | an error, by `magic-strings-elsewhere` |
| a literal beside a `const` or `static` it could use: one whose whole value is the string, and which is `pub`, or the literal is in its module or one inside it (a binary's constants are its own) | an error. Use the constant if it names the same concept; if it names another that shares the spelling, give the literal a name of its own |
| a literal beside a constant it could not use | judged as if the constant weren't there |
| only ever in `const`s and `static`s, under different names | not reported: two concepts that share a spelling |
| the whole value of two or more `const`s or `static`s with the same name | an error, by `magic-strings-elsewhere`, whatever the proximity and whether or not a literal has the value too. Keep one, visible to all its users |

Constants with the same name count wherever they are: in a module, a function, or an inherent `impl`. One in an `impl
Trait for X`, or a trait's own default, doesn't, as the trait chose its name; nor does a table with the string among its
entries.

Rust specifics: a literal is an argument when it is passed straight to a call, or inside `&`, `*`, `( )`, `[ ]` or a
tuple there. A literal a value is built from (`Some(..)`, `Ok(..)`, a tuple struct or variant) is elsewhere, whether or not
that value is passed on. Every literal in a macro call is an argument, except the message. A function is any `fn`, and a literal outside one belongs to the item it is in. Not counted:
messages (the format string of `format!`, `print!`/`println!`/`eprintln!`, `write!`, `panic!`, `assert!` and its kin,
`anyhow!`/`bail!`/`ensure!` and the `log`/`tracing` macros, and what is formatted into it; the arguments of `expect`,
`expect_err`, `context`, `wrap_err`, `ok_or`, `Err`, and any function of a type whose name ends in `Error`, such as
`Error::invalid` or `io::Error::other`); the literals of the compile-time macros `env!`, `option_env!`, `include!`,
`include_str!`, `include_bytes!`, `concat!` and `stringify!`, which name variables and files or build other literals;
values with no letter (a backslash and the letter after it, `"\\t"`, is an escape spelled out); values with whitespace
in them; the type names, field names and entries of `Debug` output (`f.debug_struct("Diff").field("myers", ..)`, only
on a chain that starts at a `debug_*` builder); attributes and `extern "C"`; files whose opening comment has a
line starting `@generated`; and test code: `tests/`, `benches/`, `examples/`, and anything under `#[test]` or
`#[cfg(test)]`.

Labels aren't counted either: a literal passed straight to a parameter of the package's own functions that only reaches
a message, like `check("JSON", token)` where `check` only puts it in an `Err`. A function matches a call by name and
number of arguments, and only a call that can reach the package's own code: `f(..)`, `Type::f(..)`, `Self::f(..)`, a
path through `crate`, `self`, `super` or one of the package's modules, or `self.f(..)`. `fs::read(..)` and
`v.push(..)` never match, whatever the package calls its own functions. A parameter that is used any other way, or
passed to a function that isn't known to take a message, is a value.

A package changes these in its `Cargo.toml`, a workspace's root sets them in `[workspace.metadata.black]` for every
package that doesn't set its own, and a module's table sets them for part of a package. `sync` keeps them all.

```toml
[package.metadata.black]
magic-strings = "warn"              # values passed as arguments: "deny" (default), "warn" or "allow"
magic-strings-elsewhere = "warn"    # the most a value that is never an argument can be: "deny" (default), "warn" or "allow"
magic-strings-across-packages = "deny" # a constant that several packages of the workspace define: "warn" (default), "deny" or "allow"
magic-strings-whitespace = true     # also check values with whitespace in them (default false)
magic-strings-proximity = "file"    # how close a value's literals may sit and go unreported: "none" (default), "statement", "function", "file", "module", "crate"

[package.metadata.black.modules."cli"]  # the module cli and the modules inside it; "cli::log" for one of those
magic-strings = "warn"
magic-strings-proximity = "module"
```

`magic-strings = "allow"` turns the check off for the package; `magic-strings-elsewhere = "warn"` or `"allow"` lowers
it for values that are never an argument.
Values with whitespace in them (a space, a tab, a newline) are skipped unless `magic-strings-whitespace = true`: keys,
headers and flags have none, so such a value is almost always text for people.

`magic-strings-proximity` loosens the check: a value whose literals all sit this close together isn't reported,
however many are arguments. By default nothing is close, and a repeat is reported wherever it sits. A constant among
them is never close: a constant plus a literal should use the constant, and two constants with one name should be one.

| Proximity | Literals are close when they are all in |
|---|---|
| `"none"` (default) | never: every repeat is reported |
| `"statement"` | one statement, or one branch's head and what it leads to: a match arm's pattern and guard with its expression or its block's first statement, an `if`'s condition with its block's first statement. Line breaks don't matter. An `if` or `match` inside another statement, such as a `let`, is part of that statement |
| `"function"` | one function, or one item outside a function |
| `"file"` | one file |
| `"module"` | one module below the crate root and the modules inside it (`cli`, `cli::log`), or the root module's own files |
| `"crate"` | the package: nothing is reported but what a constant is part of |

A module's table, `[package.metadata.black.modules."cli::log"]` (with or without `crate::`), takes the same
settings for that module and the modules inside it. A file's module comes from its path: `src/cli/log.rs` and
`src/cli/log/mod.rs` are `cli::log`; `src/lib.rs`, `src/main.rs`, `src/bin/*.rs` and `build.rs` are the crate root. The
longest matching table decides each setting it sets; the rest come from the next module up, then the package, then the
workspace. A value whose literals are in modules with different settings takes the most severe level and the narrowest
proximity among them, and a module set to `"allow"` isn't counted at all.

Each finding lists first the places that make it its level: for a value passed as an argument, its arguments and the
other uses in their files. Uses in files with no argument follow on one line, by file. Errors are always listed. Values
that only warn are counted on one line, so the build output stays short; `cargo black check --warnings` lists them too.

### Across packages

A constant that several packages of a workspace define, with one name and value, may be one concept defined twice, or
two that happen to agree. Sharing it takes a crate that all its users depend on, which isn't always worth it. So this is
a warning by default, and `magic-strings-across-packages` sets its level, for a workspace, a package or a module. The
constants that count are the same as within a package.

Each finding says whether one of the definitions could already be used: whether it is public, by `pub mod` or `pub use`,
in a library that another of the packages has as a normal dependency. Then it names it (`my_core::refs::HEAD`) and the
packages that can use it. It follows `pub use` within the library, but not from one library to another, nor `#[path]`,
so "none is public" can be wrong about a constant that is only public that way.

A definition in a package or module set to `"allow"` isn't counted, nor is one where `magic-strings` is `"allow"`; the
rest take the most severe of their levels. Warnings have a count of their own, and `--warnings` lists them.

## Discarded results

An error dropped on purpose is written `let _ = <call>;`, so that one search finds them all, and Clippy's
`let_underscore_must_use` then asks for the reason: `#[expect(clippy::let_underscore_must_use, reason = "...")]`
([don't swallow errors](guide/correctness/errors/dont-swallow.md)). No lint sees the ways round that form, so `check`
reports two of them, in a package's non-test code, as errors:

- **`drop(<call>)`**, also as `mem::drop`: `drop(fs::remove_file(path))`. Dropping a variable (`drop(guard)`) is fine, and
  so are `drop(f()?)` and `drop` passed as a function.
- **A `match` that does nothing with a `Result`**: every arm is empty (`{}` or `()`) and has no guard, as in
  `match f() { Ok(()) | Err(_) => {} }`. A comment in the arm doesn't change that; the reason goes in the `#[expect]`.

The check reads the syntax, not the types, so it also reports most calls whose value isn't a `Result`:
`let _ = <call>;` does the same, and Clippy asks for no reason there. It passes over the few that never return one in
the standard library:

- `.pop()`, `.pop_front()`, `.pop_back()`, `.pop_first()`, `.pop_last()` and `.take()`, with no arguments
- `.drain()` and `.drain(range)`
- `mem::take(..)`

`.next()` isn't among them, as an iterator that reads something (`lines()`, `read_dir(..)`) gives an `Option` of a
`Result`, nor is `.remove(..)`, which can fail in many libraries. There is no setting.

## Printing

`println!` panics when its reader has gone (`tool | head`), and output from many places can't be escaped in one, so a
program writes to the terminal through one console type ([no markup from
strings](guide/correctness/values/no-markup-from-strings.md)). `check` reports `print!`, `println!`, `eprint!`,
`eprintln!` and `dbg!` in a package's non-test code, as errors. A print passes when a comment says why:
`// may print: <reason>`, on a line of the call, or in the comment lines directly above the call or its statement.

```rust
// may print: the console isn't there yet, and this is the last thing the program does
eprintln!("no terminal: {e}");
```

Tests, examples and benchmarks print as they like, their helper functions included. So does `build.rs` to standard
output, which is how it talks to cargo. Clippy's `print_stdout` and `print_stderr` aren't used, as they report the
helpers of a file in `tests/` and all of `examples/`. The price is that the editor doesn't show these, only `check`.

The check reads the syntax, not what a macro expands to: a print among another macro's arguments is found, and so is
one in the body of a `macro_rules!`, once, where it is written. There is no setting.

## Unbounded reads

A read that takes everything its source has gives whoever writes the source the size of the program's memory. `check`
reports these in a package's non-test code:

- `fs::read(..)`, `fs::read_to_string(..)` (also written `std::fs::...`) and `io::read_to_string(..)`
- `.read_to_end(..)` and `.read_to_string(..)`

A read passes when its reader is cut off by `.take(limit)` in the same chain of calls (`file.take(MAX).read_to_end(&mut
buf)`), or when a comment says why it needs no limit: `// no limit: <reason>`, on a line of the read, or in the comment
lines directly above the read or its statement.

```rust
// no limit: our own index, which this program wrote
let index = fs::read(path)?;
```

The check reads the syntax, not the types. A limit set in an earlier statement isn't seen, a method of one of these
names on any type counts, and a function imported by its own name (`use std::fs::read_to_string;`) or a read inside a
macro's arguments isn't found.

`unbounded-reads` sets the level: `"warn"` (default), `"deny"` or `"allow"`, in the same tables as the magic-string
settings (the package's, the workspace's and a module's), and `sync` keeps it. Warnings are counted on one line;
`cargo black check --warnings` lists them.

```toml
[package.metadata.black]
unbounded-reads = "deny"
```

## Lossy bytes

`String::from_utf8_lossy(..)` and `.to_string_lossy()` turn every byte that isn't UTF-8 into the same `�`. That is for
showing it to people; whatever is written, opened or compared needs the original bytes ([bytes aren't
text](guide/conventions/values/bytes-not-text.md)). `check` reports such text turned back into bytes in a package's
non-test code:

- by `.as_bytes()`, `.into_bytes()` or `.bytes()`
- into a path or an `OsStr`, by `Path::new(..)`, `PathBuf::from(..)`, `OsStr::new(..)`, `OsStr::from_bytes(..)`,
  `OsString::from(..)` or `OsString::from_vec(..)`

The text may have been copied or trimmed since (`.into_owned()`, `.to_string()`, `.trim()`), in the same chain of calls
or through a `let` of the same function. A place passes when a comment says why: `// lossy: <reason>`, on a line of the
expression, or in the comment lines directly above it or its statement. At the `let` that keeps the text, it covers
every use of that name.

```rust
// lossy: a line for the terminal, which wants text
let line = String::from_utf8_lossy(&name);
out.write_all(line.as_bytes())?;
```

The check reads the syntax, not the types, and only these simple cases: lossy text that is formatted into another
string, kept in a field, passed to a function or used in a macro's arguments isn't followed.

`lossy-bytes` sets the level: `"warn"` (default), `"deny"` or `"allow"`, in the same tables as `unbounded-reads`, and
the warnings are counted and listed the same way.
