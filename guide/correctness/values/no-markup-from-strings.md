# Rust: markup, SQL, shell

`format!` is concatenation: don't build HTML, SQL, or a shell line with it. Use a template engine that escapes by
default (askama, maud), bound parameters (sqlx's `query!` / `bind`), and `Command::new(program).arg(x)`, not
`Command::new("sh").arg("-c").arg(format!(...))`.

For a terminal, print outside text through one writer that escapes control characters. `println!` goes round it, and also
panics when its reader has gone (`tool | head`); `writeln!` returns the error. `cargo black check` rejects `println!` and
its kin outside test code ([README](../../../README.md#printing)).
