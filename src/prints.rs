//! The printing check: one writer for the terminal (black correctness/values/no-markup-from-strings). `println!` panics when
//! the reader has gone (`tool | head`), and output from many places can't be escaped in one. It reports `print!`, `println!`,
//! `eprint!`, `eprintln!` and `dbg!`, unless a comment says why: `// may print: <reason>`, on a line of the call or directly
//! above it or its statement.
//!
//! Clippy's `print_stdout` and `print_stderr` find the same, but know only `#[test]` functions and `#[cfg(test)]` modules as
//! test code, not the helpers of a file in `tests/`, nor `examples/`.

use std::path::{Path, PathBuf};

use proc_macro2::{Span, TokenStream, TokenTree};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

use crate::reasons::Reasons;
use crate::sources::{BUILD_SCRIPT, Source, impl_item_attrs, is_test, item_attrs};

/// The macros that print a message to standard output, which is how a build script talks to cargo.
pub const TO_STDOUT: [&str; 2] = ["print", "println"];
/// The macros that print a message to standard error.
pub const TO_STDERR: [&str; 2] = ["eprint", "eprintln"];
/// The macro that prints a value to standard error while debugging.
const DEBUGGING: &str = "dbg";
/// The crate the macros are in, where a path names one.
const STD: &str = "std";

/// What a comment that excuses a print starts with; its reason follows.
const MARKER: &str = "// may print: ";

/// A print, and where it is: its file, its 1-based line and column, and the macro's name.
pub struct Print {
	pub file: PathBuf,
	pub line: usize,
	pub column: usize,
	pub name: String,
}

/// Every print in these files of the package, in their order.
pub fn prints(package_dir: &Path, sources: &[Source]) -> Vec<Print> {
	let mut found = Vec::new();
	for Source { path, text, syntax } in sources {
		let build_script = *path == package_dir.join(BUILD_SCRIPT);
		let mut finder = Finder { reasons: Reasons::new(text, MARKER), build_script, found: Vec::new() };
		finder.visit_file(syntax);
		found.extend(finder.found.into_iter().map(|(name, span)| {
			let start = span.start();
			Print { file: path.clone(), line: start.line, column: start.column + 1, name }
		}));
	}
	found
}

struct Finder<'a> {
	reasons: Reasons<'a>,
	/// Whether the file is the package's build script.
	build_script: bool,
	found: Vec<(String, Span)>,
}

impl Finder<'_> {
	/// Reports the macro if it is one that prints, unless a comment excuses it. `whole` is all of the call.
	fn call(&mut self, macro_name: &syn::Ident, whole: Span) {
		let name = macro_name.to_string();
		let to_stdout = TO_STDOUT.contains(&name.as_str());
		let prints = to_stdout || TO_STDERR.contains(&name.as_str()) || name == DEBUGGING;
		if prints && !(to_stdout && self.build_script) && !self.reasons.excuse(macro_name.span(), whole) {
			self.found.push((name, macro_name.span()));
		}
	}

	/// The macro calls among a macro's tokens, which aren't parsed: a name, `!`, and what is in brackets.
	fn tokens(&mut self, tokens: TokenStream) {
		let tokens: Vec<TokenTree> = tokens.into_iter().collect();
		for (i, token) in tokens.iter().enumerate() {
			match (token, tokens.get(i + 1), tokens.get(i + 2)) {
				(TokenTree::Ident(name), Some(TokenTree::Punct(bang)), Some(TokenTree::Group(arguments))) if bang.as_char() == '!' => {
					// `log::println!` is another crate's; `std::println!` isn't.
					let in_path = i > 0 && matches!(&tokens[i - 1], TokenTree::Punct(p) if p.as_char() == ':');
					let in_std = i > 2 && matches!(&tokens[i - 3], TokenTree::Ident(owner) if owner == STD);
					if !in_path || in_std {
						self.call(name, arguments.span());
					}
				}
				(TokenTree::Group(group), _, _) => self.tokens(group.stream()),
				_ => {}
			}
		}
	}
}

impl<'ast> Visit<'ast> for Finder<'_> {
	fn visit_item(&mut self, item: &'ast syn::Item) {
		if !is_test(item_attrs(item)) {
			visit::visit_item(self, item);
		}
	}

	fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
		if !is_test(impl_item_attrs(item)) {
			visit::visit_impl_item(self, item);
		}
	}

	fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
		let outer = self.reasons.enter(stmt);
		visit::visit_stmt(self, stmt);
		self.reasons.leave(outer);
	}

	fn visit_macro(&mut self, mac: &'ast syn::Macro) {
		let segments = &mac.path.segments;
		if let Some(name) = segments.last()
			&& (segments.len() == 1 || (segments.len() == 2 && segments[0].ident == STD))
		{
			self.call(&name.ident, mac.span());
		}
		self.tokens(mac.tokens.clone());
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn in_file(path: &str, text: &str) -> Vec<Print> {
		let source = Source { path: PathBuf::from(path), text: text.to_owned(), syntax: syn::parse_file(text).unwrap() };
		prints(Path::new("a"), &[source])
	}

	fn names(found: Vec<Print>) -> Vec<String> {
		found.into_iter().map(|p| p.name).collect()
	}

	/// The macros reported in a function with this body, in order.
	fn in_body(body: &str) -> Vec<String> {
		names(in_file("a/src/a.rs", &format!("fn f() {{\n{body}\n}}")))
	}

	#[test]
	fn each_macro_that_prints_is_reported() {
		for (body, name) in [
			("print!(\"a\");", "print"),
			("println!();", "println"),
			("eprint!(\"a\");", "eprint"),
			("eprintln!(\"{a}\");", "eprintln"),
			("let b = dbg!(a);", "dbg"),
			("std::println!(\"a\");", "println"),
			("::std::println!(\"a\");", "println"),
			("run(|| println!(\"a\"));", "println"),
			// In another macro's arguments, and in what a macro stands for.
			("select! { a => { println!(\"a\"); } }", "println"),
			("select! { a => std::println!(\"a\") }", "println"),
			("macro_rules! say { ($a:expr) => { eprintln!(\"{}\", $a) }; }", "eprintln"),
		] {
			assert_eq!(in_body(body), [name], "{body}");
		}
	}

	#[test]
	fn anything_else_is_not() {
		for body in [
			"writeln!(out, \"a\")?;",
			"format!(\"println!()\");",
			"println(a); a.print();",
			"log::println!(\"a\");",
			"select! { a => log::println!(\"a\") }",
			"check!(println != a);",
			"// println!(\"a\")",
		] {
			assert_eq!(in_body(body), Vec::<String>::new(), "{body}");
		}
	}

	#[test]
	fn a_reason_excuses_one_print() {
		for body in [
			"println!(\"a\"); // may print: one line, before the console is there",
			"// may print: one line, before the console is there\nprintln!(\"a\");",
			"select! {\n\t// may print: one line, before the console is there\n\ta => println!(\"a\"),\n}",
		] {
			assert_eq!(in_body(body), Vec::<String>::new(), "{body}");
		}
		assert_eq!(in_body("// may print: \nprintln!(\"a\");"), ["println"]);
		assert_eq!(in_body("// may print: one line\nprintln!(\"a\");\neprintln!(\"b\");"), ["eprintln"]);
	}

	#[test]
	fn a_build_script_talks_to_cargo_on_standard_output() {
		let text = "fn main() { println!(\"cargo::rerun-if-changed=a\"); eprintln!(\"a\"); }";
		assert_eq!(names(in_file("a/build.rs", text)), ["eprintln"]);
		assert_eq!(names(in_file("a/src/build.rs", text)), ["println", "eprintln"]);
	}

	#[test]
	fn test_code_is_not_checked() {
		let text = "#[test] fn a() { println!(); }\n#[cfg(test)] mod tests { fn b() { println!(); } }\nimpl S { #[cfg(test)] fn c() { println!(); } }";
		assert!(in_file("a/src/a.rs", text).is_empty());
	}

	#[test]
	fn a_print_is_placed_at_the_macros_name() {
		let found = in_file("a/src/a.rs", "fn f() {\n\tstd::println!();\n}");
		assert_eq!((found[0].line, found[0].column), (2, 7));
	}
}
