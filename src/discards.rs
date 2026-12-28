//! The discarded-result check (black correctness/errors/dont-swallow): an error dropped on purpose is dropped with
//! `let _ = <call>;`, so one search finds them all, and Clippy's `let_underscore_must_use` asks for the reason. This finds the
//! two ways round that form which no lint sees: `drop(<call>)`, and a `match` on a `Result` that does nothing with it.
//!
//! It reads the syntax alone, so it can't tell a `drop(<call>)` that discards a `Result` from one that discards anything
//! else. Both are reported: `let _ = <call>;` does the same, and there Clippy, which knows the type, decides.

use std::path::PathBuf;

use syn::visit::{self, Visit};

use crate::sources::{Source, impl_item_attrs, is_test, item_attrs};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
	/// `drop(f())`
	Drop,
	/// `match f() { Ok(()) | Err(_) => {} }`
	EmptyMatch,
}

/// A discarded result, and where it is: its file, and its 1-based line and column.
pub struct Discard {
	pub file: PathBuf,
	pub line: usize,
	pub column: usize,
	pub kind: Kind,
}

/// Every discarded result in these files, in their order.
pub fn discards(sources: &[Source]) -> Vec<Discard> {
	let mut found = Vec::new();
	for Source { path: file, syntax, .. } in sources {
		let mut finder = Finder { found: Vec::new() };
		finder.visit_file(syntax);
		found.extend(finder.found.into_iter().map(|(kind, span)| {
			let start = span.start();
			Discard { file: file.clone(), line: start.line, column: start.column + 1, kind }
		}));
	}
	found
}

struct Finder {
	found: Vec<(Kind, proc_macro2::Span)>,
}

impl<'ast> Visit<'ast> for Finder {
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

	fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
		if let syn::Expr::Path(function) = &*call.func
			&& is_drop(&function.path)
			&& matches!(call.args.first(), Some(syn::Expr::Call(_) | syn::Expr::MethodCall(_)))
			&& let Some(first) = function.path.segments.first()
		{
			self.found.push((Kind::Drop, first.ident.span()));
		}
		visit::visit_expr_call(self, call);
	}

	fn visit_expr_match(&mut self, e: &'ast syn::ExprMatch) {
		// A match covers every outcome or doesn't compile, so one that names `Ok` or `Err` covers both.
		if e.arms.iter().all(|arm| arm.guard.is_none() && is_empty(&arm.body)) && e.arms.iter().any(|arm| names_an_outcome(&arm.pat)) {
			self.found.push((Kind::EmptyMatch, e.match_token.span));
		}
		visit::visit_expr_match(self, e);
	}
}

/// The paths of the standard library's `drop`.
const DROP_PATHS: [&[&str]; 4] = [&["drop"], &["mem", "drop"], &["std", "mem", "drop"], &["core", "mem", "drop"]];

fn is_drop(path: &syn::Path) -> bool {
	DROP_PATHS.iter().any(|names| path.segments.len() == names.len() && path.segments.iter().zip(*names).all(|(segment, name)| segment.ident == name))
}

/// Whether an arm's body does nothing: `{}` or `()`.
fn is_empty(body: &syn::Expr) -> bool {
	match body {
		syn::Expr::Block(b) => b.block.stmts.is_empty(),
		syn::Expr::Tuple(t) => t.elems.is_empty(),
		_ => false,
	}
}

/// Whether a pattern is, or has as an alternative, one of `Result`'s variants: `Ok(..)`, `Err(..)` or `Result::Ok(..)`.
fn names_an_outcome(pat: &syn::Pat) -> bool {
	match pat {
		syn::Pat::Or(p) => p.cases.iter().any(names_an_outcome),
		syn::Pat::Paren(p) => names_an_outcome(&p.pat),
		syn::Pat::Reference(p) => names_an_outcome(&p.pat),
		syn::Pat::TupleStruct(p) => {
			let mut names = p.path.segments.iter().rev().map(|s| &s.ident);
			// Another enum's `Status::Ok(..)` is no `Result`'s.
			names.next().is_some_and(|name| name == "Ok" || name == "Err") && names.next().is_none_or(|owner| owner == "Result")
		}
		_ => false,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The kinds of discard in a function with this body, in order.
	fn in_body(body: &str) -> Vec<Kind> {
		in_file(&format!("fn f() {{ {body} }}"))
	}

	fn source(text: &str) -> Source {
		Source { path: PathBuf::from("src/a.rs"), text: text.to_owned(), syntax: syn::parse_file(text).unwrap() }
	}

	fn in_file(text: &str) -> Vec<Kind> {
		discards(&[source(text)]).iter().map(|d| d.kind).collect()
	}

	#[test]
	fn dropping_a_call_is_reported() {
		for body in [
			"drop(fs::remove_file(p));",
			"drop(tx.send(1));",
			"mem::drop(g());",
			"std::mem::drop(g());",
			"::std::mem::drop(g());",
			"core::mem::drop(g());",
			"run(|e| drop(g(e)));",
		] {
			assert_eq!(in_body(body), [Kind::Drop], "{body}");
		}
	}

	#[test]
	fn dropping_anything_else_is_not() {
		for body in
			["drop(x);", "drop(self.lock);", "drop(g()?);", "r.map(drop);", "r.map_or_else(drop, g);", "self.drop(g());", "pool::drop(g());", "let _ = g();"]
		{
			assert_eq!(in_body(body), [], "{body}");
		}
	}

	#[test]
	fn a_match_that_does_nothing_with_a_result_is_reported() {
		for body in [
			"match g() { Ok(()) | Err(_) => {} }",
			"match g() { Ok(_) => {} Err(_) => {} }",
			"match g() { Ok(()) => (), Err(_) => (), }",
			"match g() { Err(Gone) => {} Err(_) | Ok(_) => {} }",
			"match g() { Ok(()) => {} _ => {} }",
			"match &r { &Ok(_) | &(Err(_)) => {} }",
			"match g() { Result::Ok(_) | std::result::Result::Err(_) => { /* the receiver is gone */ } }",
		] {
			assert_eq!(in_body(body), [Kind::EmptyMatch], "{body}");
		}
	}

	#[test]
	fn a_match_that_does_something_or_is_on_something_else_is_not() {
		for body in [
			"match g() { Ok(()) => {} Err(e) => log(e), }",
			"match g() { Ok(()) => {} Err(e) => { log(e); } }",
			"match g() { Ok(n) => n, Err(_) => 0, };",
			"match g() { Ok(n) if log(n) => {} Ok(_) | Err(_) => {} }",
			"match g() { Some(_) | None => {} }",
			"match g() { Status::Ok(_) | Status::Err(_) => {} }",
			"match g() { _ => {} }",
			"match never {}",
		] {
			assert_eq!(in_body(body), [], "{body}");
		}
	}

	#[test]
	fn test_code_is_not_checked() {
		let text = "#[test] fn a() { drop(g()); }\n#[cfg(test)] mod tests { fn b() { drop(g()); } }\nimpl S { #[cfg(test)] fn c() { drop(g()); } }";
		assert_eq!(in_file(text), []);
	}

	#[test]
	fn a_discard_is_placed_where_it_starts() {
		let found = discards(&[source("fn f() {\n\tstd::mem::drop(g());\n}")]);
		assert_eq!((found[0].line, found[0].column), (2, 2));
	}
}
