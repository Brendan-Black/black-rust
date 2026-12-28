//! The lossy-bytes check (guide conventions/values/bytes-not-text): `String::from_utf8_lossy` and `.to_string_lossy()` turn
//! every bad byte into the same `�`, so text from them is for people, and the bytes to work with are the original ones. It
//! reports such text turned back into bytes, or into a path or an `OsStr`, unless a comment says why: `// lossy: <reason>`, on
//! a line of the expression or directly above it or its statement, or at the `let` that keeps the text.
//!
//! It reads the syntax alone, and only the simple cases: in one chain of calls, or through a `let` of the same function.

use std::collections::HashMap;
use std::path::PathBuf;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

use crate::reasons::Reasons;
use crate::sources::{Source, impl_item_attrs, is_test, item_attrs, path_ends_in};

/// The setting that gives the check its level, in the same tables as the magic-string settings.
pub const SETTING: &str = "lossy-bytes";

/// What a comment that excuses an expression starts with; its reason follows.
const MARKER: &str = "// lossy: ";

/// What makes lossy text: a function, by the last two parts of its path, and a method.
const LOSSY_FUNCTION: [&str; 2] = ["String", "from_utf8_lossy"];
const LOSSY_METHOD: &str = "to_string_lossy";
/// The methods, with no arguments, that give the same text again, or a piece of it.
const SAME_TEXT: [&str; 9] = ["into_owned", "to_owned", "to_string", "clone", "as_ref", "as_str", "trim", "trim_start", "trim_end"];
/// The methods that give a text's bytes.
const BYTES_METHODS: [&str; 3] = ["as_bytes", "into_bytes", "bytes"];
/// The functions that make a path or an `OsStr` of a text or of its bytes, by the last two parts of their paths.
const BYTES_FUNCTIONS: [[&str; 2]; 6] =
	[["OsStr", "from_bytes"], ["OsString", "from_vec"], ["OsStr", "new"], ["OsString", "from"], ["Path", "new"], ["PathBuf", "from"]];

/// Lossy text turned into bytes, and where that is: its file, its 1-based line and column, and what turns it.
pub struct LossyBytes {
	pub file: PathBuf,
	pub line: usize,
	pub column: usize,
	/// `.as_bytes()`, or `Path::new`.
	pub turned_by: String,
}

/// Every place in these files where lossy text becomes bytes, in their order.
pub fn lossy_bytes(sources: &[Source]) -> Vec<LossyBytes> {
	let mut found = Vec::new();
	for Source { path, text, syntax } in sources {
		let mut finder = Finder { reasons: Reasons::new(text, MARKER), names: Vec::new(), found: Vec::new() };
		finder.visit_file(syntax);
		found.extend(finder.found.into_iter().map(|(turned_by, span)| {
			let start = span.start();
			LossyBytes { file: path.clone(), line: start.line, column: start.column + 1, turned_by }
		}));
	}
	found
}

struct Finder<'a> {
	reasons: Reasons<'a>,
	/// The names in scope in the function being visited, innermost block last, and whether each is a lossy text.
	names: Vec<HashMap<String, bool>>,
	found: Vec<(String, Span)>,
}

impl Finder<'_> {
	/// Visit an item, which sees none of the names around it.
	fn in_item(&mut self, visit: impl FnOnce(&mut Self)) {
		let outer = std::mem::take(&mut self.names);
		self.in_block(visit);
		self.names = outer;
	}

	/// Visit something whose names end with it.
	fn in_block(&mut self, visit: impl FnOnce(&mut Self)) {
		self.names.push(HashMap::new());
		visit(self);
		self.names.pop();
	}

	fn bind(&mut self, name: &syn::Ident, lossy: bool) {
		if let Some(names) = self.names.last_mut() {
			names.insert(name.to_string(), lossy);
		}
	}

	/// Whether an expression is lossy text: made here, or kept by a `let`, and at most trimmed or copied since.
	fn is_lossy(&self, expr: &syn::Expr) -> bool {
		match expr {
			syn::Expr::Call(call) => matches!(&*call.func, syn::Expr::Path(function) if path_ends_in(&function.path, &LOSSY_FUNCTION)),
			syn::Expr::MethodCall(call) if call.args.is_empty() => {
				call.method == LOSSY_METHOD || (SAME_TEXT.iter().any(|name| call.method == name) && self.is_lossy(&call.receiver))
			}
			syn::Expr::Path(path) => path.path.get_ident().is_some_and(|name| {
				let name = name.to_string();
				self.names.iter().rev().find_map(|names| names.get(&name)).is_some_and(|lossy| *lossy)
			}),
			syn::Expr::Reference(e) => self.is_lossy(&e.expr),
			syn::Expr::Unary(syn::ExprUnary { op: syn::UnOp::Deref(_), expr, .. }) => self.is_lossy(expr),
			syn::Expr::Paren(e) => self.is_lossy(&e.expr),
			_ => false,
		}
	}

	/// Reports where a text becomes bytes, unless a comment excuses it. `whole` is all of the expression.
	fn turned(&mut self, by: String, name: Span, whole: Span) {
		if !self.reasons.excuse(name, whole) {
			self.found.push((by, name));
		}
	}
}

/// The name a `let` gives all of its value to: `let a = ..`, `let a: T = ..`.
fn bound_name(pat: &syn::Pat) -> Option<&syn::Ident> {
	match pat {
		syn::Pat::Ident(name) if name.subpat.is_none() => Some(&name.ident),
		syn::Pat::Type(typed) => bound_name(&typed.pat),
		_ => None,
	}
}

impl<'ast> Visit<'ast> for Finder<'_> {
	fn visit_item(&mut self, item: &'ast syn::Item) {
		if !is_test(item_attrs(item)) {
			self.in_item(|f| visit::visit_item(f, item));
		}
	}

	fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
		if !is_test(impl_item_attrs(item)) {
			self.in_item(|f| visit::visit_impl_item(f, item));
		}
	}

	fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
		self.in_item(|f| visit::visit_trait_item(f, item));
	}

	fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
		let outer = self.reasons.enter(stmt);
		visit::visit_stmt(self, stmt);
		self.reasons.leave(outer);
	}

	fn visit_block(&mut self, block: &'ast syn::Block) {
		self.in_block(|f| visit::visit_block(f, block));
	}

	fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
		self.in_block(|f| visit::visit_expr_closure(f, closure));
	}

	fn visit_expr_for_loop(&mut self, e: &'ast syn::ExprForLoop) {
		self.in_block(|f| visit::visit_expr_for_loop(f, e));
	}

	fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
		self.in_block(|f| visit::visit_expr_if(f, e));
	}

	fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
		self.in_block(|f| visit::visit_expr_while(f, e));
	}

	fn visit_arm(&mut self, arm: &'ast syn::Arm) {
		self.in_block(|f| visit::visit_arm(f, arm));
	}

	fn visit_local(&mut self, local: &'ast syn::Local) {
		// The value is computed before the names are there: `let a = a.trim();`.
		if let Some(init) = &local.init {
			self.visit_expr(&init.expr);
			if let Some((_, otherwise)) = &init.diverge {
				self.visit_expr(otherwise);
			}
		}
		let lossy = local.init.as_ref().is_some_and(|init| self.is_lossy(&init.expr)) && !self.reasons.excuse(local.let_token.span, local.span());
		self.visit_pat(&local.pat);
		if let (true, Some(name)) = (lossy, bound_name(&local.pat)) {
			self.bind(name, true);
		}
	}

	fn visit_expr_let(&mut self, e: &'ast syn::ExprLet) {
		self.visit_expr(&e.expr);
		self.visit_pat(&e.pat);
	}

	/// Any name a pattern binds hides the one there was.
	fn visit_pat_ident(&mut self, name: &'ast syn::PatIdent) {
		self.bind(&name.ident, false);
		visit::visit_pat_ident(self, name);
	}

	fn visit_expr_assign(&mut self, assign: &'ast syn::ExprAssign) {
		visit::visit_expr_assign(self, assign);
		// It may hold another text from here on.
		if let syn::Expr::Path(path) = &*assign.left
			&& let Some(name) = path.path.get_ident()
		{
			let name = name.to_string();
			if let Some(lossy) = self.names.iter_mut().rev().find_map(|names| names.get_mut(&name)) {
				*lossy = false;
			}
		}
	}

	fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
		visit::visit_expr_method_call(self, call);
		if BYTES_METHODS.iter().any(|name| call.method == name) && self.is_lossy(&call.receiver) {
			self.turned(format!(".{}()", call.method), call.method.span(), call.span());
		}
	}

	fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
		visit::visit_expr_call(self, call);
		if let syn::Expr::Path(function) = &*call.func
			&& let Some([owner, name]) = BYTES_FUNCTIONS.iter().find(|names| path_ends_in(&function.path, names))
			&& call.args.first().is_some_and(|text| self.is_lossy(text))
		{
			self.turned(format!("{owner}::{name}"), function.span(), call.span());
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn in_file(text: &str) -> Vec<LossyBytes> {
		lossy_bytes(&[Source { path: PathBuf::from("src/a.rs"), text: text.to_owned(), syntax: syn::parse_file(text).unwrap() }])
	}

	/// What is reported in a function with this body, in order.
	fn in_body(body: &str) -> Vec<String> {
		in_file(&format!("fn f(name: &OsStr) {{\n{body}\n}}")).into_iter().map(|l| l.turned_by).collect()
	}

	#[test]
	fn lossy_text_turned_into_bytes_is_reported() {
		for (body, turned_by) in [
			("w.write_all(String::from_utf8_lossy(&b).as_bytes())?;", ".as_bytes()"),
			("let v = String::from_utf8_lossy(&b).into_owned().into_bytes();", ".into_bytes()"),
			("std::string::String::from_utf8_lossy(&b).trim().as_bytes();", ".as_bytes()"),
			("name.to_string_lossy().bytes().any(|b| b == 0);", ".bytes()"),
			("OsStr::from_bytes(name.to_string_lossy().as_bytes());", ".as_bytes()"),
			("OsStr::from_bytes(name.to_string_lossy().as_ref());", "OsStr::from_bytes"),
			("open(Path::new(&*name.to_string_lossy()));", "Path::new"),
			("PathBuf::from(name.to_string_lossy().into_owned());", "PathBuf::from"),
			// Through a `let`, or two, also from an inner block or a closure.
			("let text = String::from_utf8_lossy(&b);\nput(text.as_bytes());", ".as_bytes()"),
			("let text: String = name.to_string_lossy().to_string();\nlet line = text.trim();\nput(line.as_bytes());", ".as_bytes()"),
			("let text = name.to_string_lossy();\nif a { put(text.as_bytes()); }", ".as_bytes()"),
			("let text = name.to_string_lossy();\nrun(|| put(text.as_bytes()));", ".as_bytes()"),
		] {
			assert_eq!(in_body(body), [turned_by], "{body}");
		}
	}

	#[test]
	fn text_for_people_and_other_text_is_not() {
		for body in [
			"show(&String::from_utf8_lossy(&b));",
			"let text = name.to_string_lossy();\nshow(&text);",
			"String::from_utf8(b)?.as_bytes();",
			"name.to_str()?.as_bytes();",
			"name.as_bytes();",
			// What is made of it is another text.
			"let text = format!(\"{}\", name.to_string_lossy());\nput(text.as_bytes());",
			"name.to_string_lossy().replace('a', \"b\").as_bytes();",
			"name.to_string_lossy().len();",
		] {
			assert_eq!(in_body(body), Vec::<String>::new(), "{body}");
		}
	}

	#[test]
	fn a_name_that_holds_something_else_by_then_is_not() {
		let lossy = "let text = name.to_string_lossy().into_owned();";
		for rest in [
			"let text = title();\nput(text.as_bytes());",
			"run(|text| put(text.as_bytes()));",
			"for text in titles { put(text.as_bytes()); }",
			"if let Some(text) = title() { put(text.as_bytes()); }",
			"match title() { Some(text) => put(text.as_bytes()), None => {} }",
			"text = title();\nput(text.as_bytes());",
			"fn g(text: &str) { put(text.as_bytes()); }",
		] {
			assert_eq!(in_body(&format!("{lossy}\n{rest}")), Vec::<String>::new(), "{rest}");
		}
		// The inner name ends with its block, and a function sees none of another's.
		assert_eq!(in_body("{ let text = name.to_string_lossy(); }\nput(text.as_bytes());"), Vec::<String>::new());
		assert_eq!(in_body(&format!("{lossy}\n{{ let text = title(); }}\nput(text.as_bytes());")), [".as_bytes()"]);
	}

	#[test]
	fn a_reason_excuses_the_place_or_the_let() {
		for body in [
			"put(name.to_string_lossy().as_bytes()); // lossy: shown on a terminal",
			"// lossy: shown on a terminal\nput(name.to_string_lossy().as_bytes());",
			"// lossy: shown on a terminal\nlet text = name.to_string_lossy();\nput(text.as_bytes());",
		] {
			assert_eq!(in_body(body), Vec::<String>::new(), "{body}");
		}
		assert_eq!(in_body("// lossy: \nput(name.to_string_lossy().as_bytes());"), [".as_bytes()"]);
	}

	#[test]
	fn test_code_is_not_checked() {
		let call = "Path::new(&*a.to_string_lossy());";
		let text = format!("#[test] fn a() {{ {call} }}\n#[cfg(test)] mod tests {{ fn b() {{ {call} }} }}\nimpl S {{ #[cfg(test)] fn c() {{ {call} }} }}");
		assert!(in_file(&text).is_empty());
	}

	#[test]
	fn a_finding_is_placed_where_the_text_becomes_bytes() {
		let found = in_file("fn f() {\n\tput(String::from_utf8_lossy(&b)\n\t\t.as_bytes());\n\tstd::path::Path::new(&a.to_string_lossy());\n}");
		let places: Vec<(usize, usize)> = found.iter().map(|l| (l.line, l.column)).collect();
		assert_eq!(places, [(3, 4), (4, 2)]);
	}
}
