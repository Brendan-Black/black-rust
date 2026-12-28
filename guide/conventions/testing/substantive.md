# Rust: skipped tests

`cargo test` knows no skip at run time: a test that returns early is counted as passed, and what it printed with
`println!` or `eprintln!` is hidden.

- **Fail by default:** `panic!("openssl isn't installed, and this test needs it")`, from one helper in `tests/` that
  looks for the tool by running it, not by what the code under test says.
- **Skip only when told to:** the helper reads an environment variable that names what may be missing
  (`MYAPP_TESTS_WITHOUT=openssl`), and nothing sets it by default.
- **Show it:** write the skip with `writeln!(io::stderr(), ...)`. `cargo test` hides what the print macros write in a
  test that passes, but not this.
- **`#[ignore = "needs openssl"]`** is a skip that the run counts and gives the reason for, where it is known
  beforehand: a slow test, or one for a tool few have. Something must still run it, with `--include-ignored`.
