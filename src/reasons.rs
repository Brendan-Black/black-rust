//! The comments that excuse one place from a check, each with its reason: `// no limit: <reason>`. Such a comment stands on a
//! line of the expression it excuses, or in the comment lines directly above that expression or its statement.

use proc_macro2::Span;
use syn::spanned::Spanned;

const COMMENT: &str = "//";

/// One check's reasons in one file, and the statement the check is in as it visits the file.
pub struct Reasons<'a> {
	lines: Vec<&'a str>,
	/// What the comment starts with; its reason follows.
	marker: &'static str,
	/// The line the innermost statement being visited starts on.
	statement: Option<usize>,
}

impl<'a> Reasons<'a> {
	pub fn new(text: &'a str, marker: &'static str) -> Self {
		Self { lines: text.lines().collect(), marker, statement: None }
	}

	/// Visiting a statement starts; what this returns is for [`Self::leave`], when its visit ends.
	pub fn enter(&mut self, statement: &syn::Stmt) -> Option<usize> {
		self.statement.replace(statement.span().start().line)
	}

	pub fn leave(&mut self, outer: Option<usize>) {
		self.statement = outer;
	}

	/// Whether a comment excuses an expression in the statement being visited. `name` is where it is reported; `whole` is all of it.
	pub fn excuse(&self, name: Span, whole: Span) -> bool {
		let lines = [Some(name.start().line), Some(whole.start().line), Some(whole.end().line), self.statement];
		lines.into_iter().flatten().any(|line| self.on_or_above(line))
	}

	/// Whether the 1-based line, or a comment line directly above it, gives a reason.
	fn on_or_above(&self, line: usize) -> bool {
		let Some((own, above)) = self.lines.get(..line).and_then(<[&str]>::split_last) else { return false };
		self.gives_reason(own) || above.iter().rev().take_while(|line| line.trim_start().starts_with(COMMENT)).any(|line| self.gives_reason(line))
	}

	fn gives_reason(&self, line: &str) -> bool {
		line.split_once(self.marker).is_some_and(|(_, reason)| reason.contains(char::is_alphanumeric))
	}
}
