//! How `check` lists what its source checks find: errors always; warnings only on request, and otherwise as a count for each
//! check, so they aren't a wall of text nobody reads on every run.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::Path;

use crate::WARNINGS_FLAG;
use crate::console::Console;
use crate::magic_strings::Level;

const WARNING_LABEL: &str = "warning";
const ERROR_LABEL: &str = "error";

/// The checks whose findings can be warnings, in the order their counts are listed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Check {
	MagicStrings,
	AcrossPackages,
	UnboundedReads,
	LossyBytes,
}

impl Check {
	/// What its findings are called where they are only counted.
	fn counted(self) -> &'static str {
		match self {
			Self::MagicStrings => "more magic string(s)",
			Self::AcrossPackages => "constant(s) repeated across packages",
			Self::UnboundedReads => "unbounded read(s)",
			Self::LossyBytes => "lossy text(s) turned into bytes",
		}
	}
}

pub struct Report<'a, 'c> {
	console: &'a mut Console<'c>,
	/// The workspace's root, which files are shown relative to.
	root: &'a Path,
	list_warnings: bool,
	/// How many warnings of each check weren't listed.
	unlisted: BTreeMap<Check, usize>,
	failed: bool,
}

impl<'a, 'c> Report<'a, 'c> {
	pub fn new(console: &'a mut Console<'c>, root: &'a Path, list_warnings: bool) -> Self {
		Self { console, root, list_warnings, unlisted: BTreeMap::new(), failed: false }
	}

	/// A file as the report shows it: by its path in the workspace.
	pub fn file(&self, file: &Path) -> String {
		file.strip_prefix(self.root).unwrap_or(file).display().to_string()
	}

	/// A place as the report shows it. The line and the column are 1-based.
	pub fn place(&self, file: &Path, line: usize, column: usize) -> String {
		format!("{}:{line}:{column}", self.file(file))
	}

	/// A finding of this level, and the lines that say where it is.
	pub fn finding(&mut self, check: Check, level: Level, problem: impl Display, details: &[String]) -> Result<(), String> {
		match level {
			Level::Allow => Ok(()),
			Level::Warn if self.list_warnings => self.list(WARNING_LABEL, problem, details),
			Level::Warn => {
				*self.unlisted.entry(check).or_default() += 1;
				Ok(())
			}
			Level::Deny => self.error(problem, details),
		}
	}

	/// A finding that is an error whatever the settings say.
	pub fn error(&mut self, problem: impl Display, details: &[String]) -> Result<(), String> {
		self.failed = true;
		self.list(ERROR_LABEL, problem, details)
	}

	pub fn note(&mut self, note: impl Display) -> Result<(), String> {
		self.console.error(format_args!("note: {note}"))
	}

	fn list(&mut self, label: &str, problem: impl Display, details: &[String]) -> Result<(), String> {
		self.console.error(format_args!("{label}: {problem}"))?;
		details.iter().try_for_each(|line| self.console.error(format_args!("  {line}")))
	}

	/// Counts the warnings that weren't listed, and says whether there were no errors.
	pub fn finish(self) -> Result<bool, String> {
		for (check, count) in self.unlisted {
			self.console.error(format_args!("{WARNING_LABEL}: {count} {} that only warn; `cargo black check {WARNINGS_FLAG}` lists them", check.counted()))?;
		}
		Ok(!self.failed)
	}
}
