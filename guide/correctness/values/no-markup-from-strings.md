# Rust: markup, SQL, shell

`format!` is concatenation: don't build HTML, SQL, or a shell line with it. Use a template engine that escapes by
default (askama, maud), bound parameters (sqlx's `query!` / `bind`), and `Command::new(program).arg(x)`, not
`Command::new("sh").arg("-c").arg(format!(...))`.

For a terminal, print outside text through one writer that escapes control characters; `print_stdout` and `print_stderr`
keep `println!` from going round it. `println!` also panics when its reader has gone (`tool | head`); `writeln!` returns
the error.
