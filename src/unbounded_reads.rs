//! The unbounded-read check: a read that takes everything its source has gives whoever writes the source the size of the
//! program's memory. It reports `fs::read`, `fs::read_to_string`, `io::read_to_string`, `.read_to_end(..)` and
//! `.read_to_string(..)`, unless what is read is cut off by `.take(limit)` or a comment says why it needs no limit:
//! `// no limit: <reason>`, on a line of the read or directly above it or its statement.
//!
//! It reads the syntax alone, so it sees a limit only in the read's own receiver chain, and any method of one of these
//! names counts, whatever its type.

use std::path::PathBuf;

use syn::spanned::Spanned;
use syn::visit::{self, Visit};

use crate::sources::{Source, impl_item_attrs, is_test, item_attrs};

/// The setting that gives the check its level, in the same tables as the magic-string settings.
pub const SETTING: &str = "unbounded-reads";

/// What a comment that excuses a read starts with; its reason follows.
const MARKER: &str = "// no limit: ";
const COMMENT: &str = "//";

/// The functions that read all of a file or a reader, as the last two parts of their paths.
const FUNCTIONS: [[&str; 2]; 3] = [["fs", "read"], ["fs", "read_to_string"], ["io", "read_to_string"]];
/// The methods that read all of a reader.
const METHODS: [&str; 2] = ["read_to_end", "read_to_string"];
/// The method that cuts a reader off. It has one argument, unlike `Option::take`.
const LIMIT: &str = "take";

/// A read with no limit, and where it is: its file, its 1-based line and column, and what reads.
pub struct Unbounded {
	pub file: PathBuf,
	pub line: usize,
	pub column: usize,
	/// `fs::read`, or `.read_to_end()`.
	pub read: String,
}

/// Every unbounded read in these files, in their order.
pub fn unbounded_reads(sources: &[Source]) -> Vec<Unbounded> {
	let mut found = Vec::new();
	for Source { path, text, syntax } in sources {
		let mut finder = Finder { lines: text.lines().collect(), statement: None, found: Vec::new() };
		finder.visit_file(syntax);
		found.extend(finder.found.into_iter().map(|(read, span)| {
			let start = span.start();
			Unbounded { file: path.clone(), line: start.line, column: start.column + 1, read }
		}));
	}
	found
}

struct Finder<'a> {
	lines: Vec<&'a str>,
	/// The line the innermost statement being visited starts on.
	statement: Option<usize>,
	found: Vec<(String, proc_macro2::Span)>,
}

impl Finder<'_> {
	/// Reports a read, unless a comment excuses it. `name` is where the read is named; `call` is all of the expression.
	fn read(&mut self, read: String, name: proc_macro2::Span, call: proc_macro2::Span) {
		let lines = [Some(name.start().line), Some(call.start().line), Some(call.end().line), self.statement];
		if !lines.into_iter().flatten().any(|line| self.excused(line)) {
			self.found.push((read, name));
		}
	}

	/// Whether the 1-based line, or a comment line directly above it, says why there is no limit.
	fn excused(&self, line: usize) -> bool {
		let Some((own, above)) = self.lines.get(..line).and_then(<[&str]>::split_last) else { return false };
		gives_reason(own) || above.iter().rev().take_while(|line| line.trim_start().starts_with(COMMENT)).any(|line| gives_reason(line))
	}
}

fn gives_reason(line: &str) -> bool {
	line.split_once(MARKER).is_some_and(|(_, reason)| reason.contains(char::is_alphanumeric))
}

/// Whether a reader is cut off: a `.take(limit)` somewhere in the chain of calls that made it.
fn is_limited(reader: &syn::Expr) -> bool {
	match reader {
		syn::Expr::MethodCall(call) => (call.method == LIMIT && call.args.len() == 1) || is_limited(&call.receiver),
		syn::Expr::Await(e) => is_limited(&e.base),
		syn::Expr::Try(e) => is_limited(&e.expr),
		syn::Expr::Paren(e) => is_limited(&e.expr),
		syn::Expr::Reference(e) => is_limited(&e.expr),
		_ => false,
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
		let outer = self.statement.replace(stmt.span().start().line);
		visit::visit_stmt(self, stmt);
		self.statement = outer;
	}

	fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
		if let syn::Expr::Path(function) = &*call.func {
			let mut names = function.path.segments.iter().rev().map(|s| &s.ident);
			if let (Some(name), Some(owner)) = (names.next(), names.next())
				&& let Some([module, read]) = FUNCTIONS.iter().find(|[module, read]| owner == module && name == read)
				// `io::read_to_string(file.take(limit))`; a path has no chain to limit it.
				&& !call.args.first().is_some_and(is_limited)
			{
				self.read(format!("{module}::{read}"), function.span(), call.span());
			}
		}
		visit::visit_expr_call(self, call);
	}

	fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
		if METHODS.iter().any(|method| call.method == method) && !is_limited(&call.receiver) {
			self.read(format!(".{}()", call.method), call.method.span(), call.span());
		}
		visit::visit_expr_method_call(self, call);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn in_file(text: &str) -> Vec<Unbounded> {
		unbounded_reads(&[Source { path: PathBuf::from("src/a.rs"), text: text.to_owned(), syntax: syn::parse_file(text).unwrap() }])
	}

	/// What is reported in a function with this body, in order.
	fn in_body(body: &str) -> Vec<String> {
		in_file(&format!("fn f() {{\n{body}\n}}")).into_iter().map(|u| u.read).collect()
	}

	#[test]
	fn each_kind_of_read_is_reported() {
		for (body, read) in [
			("fs::read(p);", "fs::read"),
			("std::fs::read(p)?;", "fs::read"),
			("::std::fs::read(p);", "fs::read"),
			("tokio::fs::read(p).await;", "fs::read"),
			("fs::read_to_string(p);", "fs::read_to_string"),
			("std::fs::read_to_string(p);", "fs::read_to_string"),
			("io::read_to_string(r);", "io::read_to_string"),
			("std::io::read_to_string(io::stdin());", "io::read_to_string"),
			("file.read_to_end(&mut v)?;", ".read_to_end()"),
			("file.read_to_string(&mut s)?;", ".read_to_string()"),
			("io::stdin().lock().read_to_end(&mut v)?;", ".read_to_end()"),
			// `Option::take` has no argument, and limits nothing.
			("child.stdout.take().unwrap().read_to_end(&mut v)?;", ".read_to_end()"),
			("run(|p| fs::read(p));", "fs::read"),
		] {
			assert_eq!(in_body(body), [read], "{body}");
		}
	}

	#[test]
	fn a_limited_read_or_another_call_is_not() {
		for body in [
			"file.take(MAX).read_to_end(&mut v)?;",
			"file.by_ref().take(MAX).read_to_string(&mut s)?;",
			"(&mut file).take(MAX).read_to_end(&mut v)?;",
			"File::open(p)?.take(MAX).read_to_end(&mut v)?;",
			"r.take(MAX).chain(tail).read_to_end(&mut v)?;",
			"io::read_to_string(file.take(MAX))?;",
			"read(p); crate::read(p); read_to_string(p);",
			"fs::read_dir(p); fs::read_link(p); file.read(&mut v)?; file.read_exact(&mut v)?;",
		] {
			assert_eq!(in_body(body), Vec::<String>::new(), "{body}");
		}
	}

	#[test]
	fn a_reason_on_the_line_or_above_excuses_a_read() {
		for body in [
			"fs::read(p); // no limit: our own file",
			"// no limit: our own file\nfs::read(p);",
			"// no limit: our own file, which\n// this program wrote\nlet x = fs::read(p);",
			"// Ours.\n// no limit: our own file\n#[expect(unused, reason = \"x\")]\nlet x =\n\tfs::read(p);",
			// Above the statement, above the expression, and above the method's own line.
			"// no limit: our own file\nlet x = open(p)?\n\t.read_to_end(&mut v)?;",
			"let x = Some(\n\t// no limit: our own file\n\tfs::read(p),\n);",
			"let x = file\n\t// no limit: our own file\n\t.read_to_end(&mut v);",
			"let x = file\n\t.read_to_end(&mut v); // no limit: our own file",
			"file.read_to_end(\n\t&mut v,\n)?; // no limit: our own file",
			"match p {\n\t// no limit: our own file\n\tSome(p) => fs::read(p),\n}",
		] {
			assert_eq!(in_body(body), Vec::<String>::new(), "{body}");
		}
		let item = "// no limit: our own file\nfn f() -> Vec<u8> { fs::read(P) }";
		assert_eq!(in_file(item).len(), 0);
	}

	#[test]
	fn anything_less_does_not() {
		for body in [
			// No reason.
			"fs::read(p); // no limit:",
			"// no limit: \nfs::read(p);",
			"// no limit: ...\nfs::read(p);",
			// Not the marker.
			"// unlimited, as it is our own\nfs::read(p);",
			// Not directly above: a blank line, or code, in between.
			"// no limit: our own file\n\nfs::read(p);",
			"// no limit: our own file\nlet a = 1;\nfs::read(p);",
			"g(); // no limit: our own file\nfs::read(p);",
			// Above an outer statement, not the read's own.
			"// no limit: our own file\nif a {\n\tb();\n\tfs::read(p);\n}",
		] {
			assert_eq!(in_body(body), ["fs::read"], "{body}");
		}
	}

	#[test]
	fn test_code_is_not_checked() {
		let text = "#[test] fn a() { fs::read(p); }\n#[cfg(test)] mod tests { fn b() { fs::read(p); } }\nimpl S { #[cfg(test)] fn c() { fs::read(p); } }";
		assert!(in_file(text).is_empty());
	}

	#[test]
	fn a_read_is_placed_where_it_is_named() {
		let found = in_file("fn f() {\n\tstd::fs::read(p);\n\tfile\n\t\t.read_to_end(&mut v);\n}");
		let places: Vec<(usize, usize)> = found.iter().map(|u| (u.line, u.column)).collect();
		assert_eq!(places, [(2, 2), (4, 4)]);
	}
}
