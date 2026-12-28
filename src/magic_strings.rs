//! The magic-string check (black conventions/values/magic-strings): a string value that appears in more than one literal of a
//! package's non-test code should be named, and named once, so `check` reports every such value.
//!
//! Values match only when they are identical: same characters, same case, nothing trimmed. "orderId" matches
//! "orderId" and nothing else: not "orderid", not "orderIdList". Escapes are resolved first, so
//! `"\x41"` and `"A"` are the same value, as are a raw and a plain literal with the same contents. A byte string (`b"tree"`)
//! is checked by the same rules, and never matches a string: one can't stand where the other does.
//!
//! A value written twice is an error, wherever the two literals sit. Each literal is one of three kinds, which matter to
//! the settings. An *argument* is passed straight to a function, method or macro (`get("id")`, `.args(["--all"])`): a
//! value with an argument among its literals gets the package's `magic-strings` level. A *definition* is inside a
//! `const` or `static`: a value whose literals are all definitions, each under a name of its own, is two names that happen
//! to share a spelling, and isn't reported. Everything else (assignments, returns, comparisons, match arms, and a literal in a constructor such
//! as `Some("x")`) is *elsewhere*, and a value with no argument gets the `magic-strings-elsewhere` level.
//!
//! The same name defined twice with the same value is one concept defined twice, and is reported apart from the value's
//! literals, at the `magic-strings-elsewhere` level: see [`repeated_constants`].
//!
//! Not counted at all: values with no letter (`", "`, `"\n"`, `"404"`); values with whitespace in them, unless
//! `magic-strings-whitespace` is true; messages (the format string of `format!`, `println!`, `panic!`, `write!`, the
//! `assert` macros and the logging macros, and what is formatted into it; the arguments of `expect`, `context`,
//! `ok_or`, `Err`, and any function of a type whose name ends in `Error`, such as `io::Error::other`); the literals of
//! compile-time macros such as `env!` and `include_str!`; attributes and `extern "C"`; labels (a literal passed straight
//! to a parameter of the package's own functions that only reaches a message: see [`message_params`]); generated files
//! (a line of the opening comment that starts with `@generated`); and test code (`tests/`, `benches/`, `examples/`, and
//! items marked `#[test]` or `#[cfg(test)]`).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use syn::visit::{self, Visit};

pub mod across_packages;
mod message_params;

use crate::prints::{TO_STDERR, TO_STDOUT};
use crate::sources::{BIN_DIR, BUILD_SCRIPT, Source, impl_item_attrs, is_test, item_attrs};
use across_packages::{Exports, is_exported};
use message_params::MessageParams;

/// What a literal stands for, its escapes resolved. A string and a byte string are never the same value.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Value {
	Text(String),
	Bytes(Vec<u8>),
}

impl Value {
	/// The value of a string or byte string literal; none for any other.
	fn of(literal: &syn::Lit) -> Option<Self> {
		match literal {
			syn::Lit::Str(s) => Some(Self::Text(s.value())),
			syn::Lit::ByteStr(s) => Some(Self::Bytes(s.value())),
			_ => None,
		}
	}

	/// The value as text, to look for letters and whitespace in: bytes that aren't UTF-8 are neither.
	fn text(&self) -> Cow<'_, str> {
		match self {
			Self::Text(s) => Cow::Borrowed(s),
			Self::Bytes(b) => String::from_utf8_lossy(b),
		}
	}
}

/// As a literal: `"tree"`, or `b"tree"`.
impl fmt::Display for Value {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Text(s) => write!(f, "{s:?}"),
			Self::Bytes(b) => write!(f, "b\"{}\"", b.escape_ascii()),
		}
	}
}

/// How severe a finding is, least severe first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level {
	Allow,
	Warn,
	Deny,
}

/// The level for values passed as arguments: `[package.metadata.black]`, `[workspace.metadata.black]` for every
/// package that doesn't say, or a module's table (see [`MODULES_TABLE`]). Deny by default.
pub const SETTING: &str = "magic-strings";
/// The most severe a value that is never an argument can be, set the same way. Deny by default: a value written twice
/// is an error whether or not it is passed on.
pub const ELSEWHERE_SETTING: &str = "magic-strings-elsewhere";
/// The level for a constant that several packages of the workspace define with one name and value, set the same way: see
/// [`across_packages`]. Warn by default.
pub const ACROSS_SETTING: &str = "magic-strings-across-packages";
/// Whether values with whitespace in them are checked, set the same way: `true` or `false`. False by default: a key, a
/// header or a flag has none, so a value with a space or a newline is almost always text for people.
pub const WHITESPACE_SETTING: &str = "magic-strings-whitespace";
/// How close a value's literals must all be to be read together, and so not reported, set the same way: one of the
/// [`Proximity`] words. `"none"` by default: a repeat is reported wherever it sits.
pub const PROXIMITY_SETTING: &str = "magic-strings-proximity";
/// The table, under `[package.metadata.black]`, of settings for part of the package, keyed by module path:
/// `[package.metadata.black.modules."cli::log"]`. A module's table covers it and the modules inside it.
pub const MODULES_TABLE: &str = "modules";

/// How close a value's literals must all be to be read together, narrowest first. A constant among them is never close:
/// a constant plus a literal should use the constant.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Proximity {
	/// Nothing is close: every repeat is reported.
	None,
	/// One statement, or one branch: a match arm with its guard, or an `if`'s condition with its block. Where the
	/// formatter breaks the lines doesn't matter.
	Statement,
	/// One function (or other item).
	Function,
	File,
	/// One module below the crate root and the modules inside it (`cli` and `cli::log`), or the root module's own code.
	Module,
	/// The whole crate: only what a constant is part of is reported.
	Crate,
}

/// Each proximity by the word a manifest uses for it.
const PROXIMITIES: [(&str, Proximity); 6] = [
	("none", Proximity::None),
	("statement", Proximity::Statement),
	("function", Proximity::Function),
	("file", Proximity::File),
	("module", Proximity::Module),
	("crate", Proximity::Crate),
];

impl Proximity {
	pub fn parse(value: &str) -> Result<Self, String> {
		PROXIMITIES.iter().find(|(word, _)| *word == value).map(|(_, p)| *p).ok_or_else(|| {
			let words: Vec<String> = PROXIMITIES.iter().map(|(word, _)| format!("\"{word}\"")).collect();
			format!("{PROXIMITY_SETTING} is \"{value}\"; expected one of {}", words.join(", "))
		})
	}

	/// Whether these literals are all this close.
	fn holds(self, places: &[&Place]) -> bool {
		let Some(first) = places.first() else { return false };
		match self {
			Self::None => false,
			Self::Statement => places.iter().all(|p| p.unit == first.unit),
			Self::Function => places.iter().all(|p| p.scope == first.scope),
			Self::File => places.iter().all(|p| p.file == first.file),
			Self::Module => match first.module.first() {
				Some(top) => places.iter().all(|p| p.module.first() == Some(top)),
				None => places.iter().all(|p| p.module.is_empty()),
			},
			Self::Crate => true,
		}
	}
}

/// Each level by the word a manifest uses for it.
const LEVELS: [(&str, Level); 3] = [("deny", Level::Deny), ("warn", Level::Warn), ("allow", Level::Allow)];

impl Level {
	pub fn parse(key: &str, value: &str) -> Result<Self, String> {
		LEVELS
			.iter()
			.find(|(word, _)| *word == value)
			.map(|(_, level)| *level)
			.ok_or_else(|| format!("{key} is \"{value}\"; expected \"deny\", \"warn\" or \"allow\""))
	}
}

/// Settings as one table gives them: each may be left to the table above (a module's to its parent module's, then the
/// package's, then the workspace's).
#[derive(Clone, Copy, Default, Debug)]
pub struct Settings {
	pub level: Option<Level>,
	pub elsewhere: Option<Level>,
	/// The level of a constant repeated across packages.
	pub across: Option<Level>,
	pub whitespace: Option<bool>,
	pub proximity: Option<Proximity>,
	/// The level of the unbounded-read check, which shares these tables.
	pub unbounded_reads: Option<Level>,
	/// The level of the lossy-bytes check, likewise.
	pub lossy_bytes: Option<Level>,
}

impl Settings {
	/// These, with what they leave unset taken from `outer`.
	pub fn or(self, outer: Self) -> Self {
		Self {
			level: self.level.or(outer.level),
			elsewhere: self.elsewhere.or(outer.elsewhere),
			across: self.across.or(outer.across),
			whitespace: self.whitespace.or(outer.whitespace),
			proximity: self.proximity.or(outer.proximity),
			unbounded_reads: self.unbounded_reads.or(outer.unbounded_reads),
			lossy_bytes: self.lossy_bytes.or(outer.lossy_bytes),
		}
	}
}

/// The settings a literal is checked by, everything decided.
#[derive(Clone, Copy, Debug)]
struct Resolved {
	level: Level,
	/// Already capped at `level`.
	elsewhere: Level,
	across: Level,
	whitespace: bool,
	proximity: Proximity,
}

/// The package's settings, and its modules'.
pub struct Policy {
	package: Settings,
	/// Module path and its table, shortest path first, so a longer one is applied after (over) a shorter.
	modules: Vec<(Vec<String>, Settings)>,
}

impl Policy {
	/// `package` is the package's settings over the workspace's; `modules` maps a module path (`"cli::log"`, with or
	/// without `crate::`) to its table.
	pub fn new(package: Settings, modules: Vec<(String, Settings)>) -> Self {
		let mut modules: Vec<(Vec<String>, Settings)> = modules.into_iter().map(|(path, settings)| (module_path_of(&path), settings)).collect();
		modules.sort_by_key(|(path, _)| path.len());
		Self { package, modules }
	}

	/// A module's settings: its longest matching table's, then shorter ones', then the package's.
	pub fn settings_for(&self, module: &[String]) -> Settings {
		let mut settings = self.package;
		for (path, table) in &self.modules {
			if module.starts_with(path) {
				settings = table.or(settings);
			}
		}
		settings
	}

	/// The settings for a module, with the defaults for what none of its tables says.
	fn resolve(&self, module: &[String]) -> Resolved {
		let settings = self.settings_for(module);
		let level = settings.level.unwrap_or(Level::Deny);
		Resolved {
			level,
			elsewhere: settings.elsewhere.unwrap_or(Level::Deny).min(level),
			across: settings.across.unwrap_or(Level::Warn),
			whitespace: settings.whitespace.unwrap_or(false),
			proximity: settings.proximity.unwrap_or(Proximity::None),
		}
	}
}

/// What a path starts with to be read from the crate's root.
const CRATE_ROOT: &str = "crate";

/// `"crate::cli::log"` or `"cli::log"` as the module path `["cli", "log"]`.
fn module_path_of(path: &str) -> Vec<String> {
	path.split("::").filter(|part| !part.is_empty() && *part != CRATE_ROOT).map(str::to_owned).collect()
}

/// A file's module path, from where it is in the package: `src/cli/log.rs` and `src/cli/log/mod.rs` are `cli::log`;
/// `src/lib.rs`, `src/main.rs`, a binary in `src/bin/` and `build.rs` are the crate root.
pub fn module_of(package_dir: &Path, file: &Path) -> Vec<String> {
	let relative = file.strip_prefix(package_dir).unwrap_or(file);
	let mut parts: Vec<String> = relative.with_extension("").components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
	if parts.first().is_some_and(|p| p == "src") {
		parts.remove(0);
	}
	if parts.first().is_some_and(|p| p == BIN_DIR) || parts.as_slice() == ["lib"] || parts.as_slice() == ["main"] || parts.as_slice() == ["build"] {
		return Vec::new();
	}
	if parts.last().is_some_and(|p| p == "mod") {
		parts.pop();
	}
	parts
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
	Argument,
	Definition,
	Elsewhere,
}

impl Kind {
	/// What the report calls it.
	pub fn label(self) -> &'static str {
		match self {
			Self::Argument => "argument",
			Self::Definition => "definition",
			Self::Elsewhere => "elsewhere",
		}
	}
}

/// Where a literal is: its file, its 1-based line and column, its kind, and what it is in.
#[derive(Clone)]
pub struct Place {
	pub file: PathBuf,
	pub line: usize,
	pub column: usize,
	pub kind: Kind,
	/// The function, or other item outside one, the literal is in: unique across the package.
	scope: usize,
	/// The statement or branch the literal is in: unique across the package.
	unit: usize,
	/// The module the file is.
	module: Vec<String>,
	/// The settings of that module.
	settings: Resolved,
	/// For a definition, whether code outside its module can name it.
	public: bool,
	/// For a definition, whether its constant is a name for this string: its whole value is the literal.
	named: bool,
	/// For a definition that is a name for this string, that name, unless a trait chose it.
	name: Option<String>,
	/// For a definition that other crates can name, the path by which they do, without the crate's name.
	exported: Option<Vec<String>>,
	/// The binary the file is the root of (`src/main.rs`, `src/bin/*.rs`, `build.rs`), each a crate of its own; none for
	/// the library.
	binary: Option<PathBuf>,
}

/// A value to report: where it appears, at which level, and whether any of those is an argument.
pub struct Finding {
	pub places: Vec<Place>,
	pub level: Level,
	pub as_argument: bool,
}

impl Finding {
	/// The places that make the value this level, and the rest. For a value passed as an argument: the arguments, and
	/// the other uses in their files. Otherwise all of them.
	pub fn triggering(&self) -> (Vec<&Place>, Vec<&Place>) {
		if !self.as_argument {
			return (self.places.iter().collect(), Vec::new());
		}
		let files: Vec<&Path> = self.places.iter().filter(|p| p.kind == Kind::Argument).map(|p| p.file.as_path()).collect();
		self.places.iter().partition(|p| files.contains(&p.file.as_path()))
	}
}

/// What to report in a package.
pub struct Findings {
	/// The values written twice.
	pub values: BTreeMap<Value, Finding>,
	/// The constants defined twice, by value and name.
	pub constants: BTreeMap<(Value, String), Finding>,
	/// Every constant that is a name for its string, reported or not, for [`across_packages`].
	pub named: Vec<Constant>,
}

/// A constant that is a name for a string, by its author's choice.
pub struct Constant {
	pub value: Value,
	pub name: String,
	pub place: Place,
}

/// What to report in the package's non-test code.
pub fn findings(package_dir: &Path, parsed: &[Source], policy: &Policy) -> Findings {
	let messages = MessageParams::of(&parsed.iter().map(|source| &source.syntax).collect::<Vec<_>>());
	let exports = Exports::of(package_dir, parsed);
	let mut seen: BTreeMap<Value, Vec<Place>> = BTreeMap::new();
	let mut counters = Counters::default();
	for Source { path: file, syntax, .. } in parsed {
		let module = module_of(package_dir, file);
		let binary = is_binary_root(package_dir, file).then(|| file.clone());
		let settings = policy.resolve(&module);
		if settings.level == Level::Allow {
			// Not checked, so not counted: like a Java package set to "ignore".
			continue;
		}
		let mut finder = Finder {
			file,
			exports: &exports,
			in_library: across_packages::library_module(package_dir, file),
			module,
			settings,
			seen: &mut seen,
			definition: None,
			binary,
			nested: false,
			messages: &messages,
			owner: None,
			in_trait_impl: false,
			scope: 0,
			unit: 0,
			join_next: false,
			counters: &mut counters,
		};
		finder.in_scope(|f| f.visit_file(syntax));
	}
	let mut found = Findings { values: BTreeMap::new(), constants: BTreeMap::new(), named: Vec::new() };
	for (value, places) in seen {
		for place in &places {
			if let Some(name) = &place.name {
				found.named.push(Constant { value: value.clone(), name: name.clone(), place: place.clone() });
			}
		}
		for (name, finding) in repeated_constants(&places) {
			found.constants.insert((value.clone(), name), finding);
		}
		if let Some(finding) = finding(places) {
			found.values.insert(value, finding);
		}
	}
	found
}

/// The constants among a value's literals that are defined more than once under one name: one concept with several
/// definitions, wherever they are and whoever can see them. Constants are never close, so no proximity excuses them, and
/// never arguments, so they take the most severe of their modules' elsewhere levels.
fn repeated_constants(places: &[Place]) -> Vec<(String, Finding)> {
	let mut by_name: BTreeMap<&str, Vec<&Place>> = BTreeMap::new();
	for place in places {
		if let Some(name) = &place.name {
			by_name.entry(name).or_default().push(place);
		}
	}
	by_name
		.into_iter()
		.filter(|(_, defined)| defined.len() > 1)
		.filter_map(|(name, defined)| {
			let level = defined.iter().map(|p| p.settings.elsewhere).max()?;
			let places = defined.into_iter().cloned().collect();
			(level != Level::Allow).then(|| (name.to_owned(), Finding { places, level, as_argument: false }))
		})
		.collect()
}

/// What to report of a value's literals, if anything: a value written twice, unless every literal is a definition (see
/// [`repeated_constants`] for those), or
/// the package has set a proximity and they are all within it. A value across modules takes the most severe of their
/// levels and the narrowest of their proximities.
fn finding(places: Vec<Place>) -> Option<Finding> {
	// A constant a literal could name counts as the value's other use, and is never close: the name exists, so the
	// literal should use it. One no literal could name (a private one of another module) plays no part.
	let defined = usable_constant(&places);
	let literals: Vec<&Place> = places.iter().filter(|p| p.kind != Kind::Definition).collect();
	if literals.is_empty() || (literals.len() < 2 && !defined) {
		return None;
	}
	let proximity = places.iter().map(|p| p.settings.proximity).min()?;
	if !defined && proximity.holds(&literals) {
		return None;
	}
	let as_argument = literals.iter().any(|p| p.kind == Kind::Argument);
	let level = if as_argument { places.iter().map(|p| p.settings.level).max()? } else { places.iter().map(|p| p.settings.elsewhere).max()? };
	(level != Level::Allow).then_some(Finding { places, level, as_argument })
}

/// Whether a constant among these literals can be named where one of them is written: it is `pub`, or the literal is in
/// its module or a module inside it. A private constant of another module is no name the literal could use, so it says
/// nothing about whether the two are one concept.
fn usable_constant(places: &[Place]) -> bool {
	let literals: Vec<&Place> = places.iter().filter(|p| p.kind != Kind::Definition).collect();
	places.iter().filter(|d| d.kind == Kind::Definition).any(|d| literals.iter().any(|a| can_name(d, a)))
}

/// Whether code where `a` is can name the constant `d`. In one crate: when it is public, or `a` is in its module or one
/// inside it. A binary can name the library's public constants; the library can name none of a binary's.
fn can_name(d: &Place, a: &Place) -> bool {
	if !d.named {
		return false;
	}
	match (&d.binary, &a.binary) {
		(None, None) => d.public || a.module.starts_with(&d.module),
		(Some(x), Some(y)) if x == y => d.public || a.module.starts_with(&d.module),
		(None, Some(_)) => d.public,
		_ => false,
	}
}

/// Whether a file is a binary's root, and so a crate of its own: `src/main.rs`, `src/bin/*.rs` or `build.rs`.
fn is_binary_root(package_dir: &Path, file: &Path) -> bool {
	let relative = file.strip_prefix(package_dir).unwrap_or(file);
	relative == Path::new("src/main.rs") || relative == Path::new(BUILD_SCRIPT) || relative.parent() == Some(Path::new("src/bin"))
}

/// Whether an item can be named outside its module.
fn is_public(vis: &syn::Visibility) -> bool {
	!matches!(vis, syn::Visibility::Inherited)
}

/// Number sources, so each scope and unit gets its own number across the package.
#[derive(Default)]
struct Counters {
	scopes: usize,
	units: usize,
}

/// Methods whose string arguments are messages for people.
const MESSAGE_METHODS: [&str; 5] = ["expect", "expect_err", "context", "wrap_err", "ok_or"];
/// `Formatter`'s builders of `Debug` output, which black's debug-strings rule treats as text for people: the name they
/// take, and the field names and entries added to them (`f.debug_struct("Myers").field("minimal", &self.minimal)`).
const DEBUG_BUILDERS: [&str; 5] = ["debug_struct", "debug_tuple", "debug_map", "debug_set", "debug_list"];
/// What the `Debug` builders add: a field's name, a map's key or value, an entry.
const DEBUG_PARTS: [&str; 5] = ["field", "entry", "entries", "key", "value"];

/// Whether a call is a `Debug` builder, or adds to one: its string arguments are labels in debug output.
fn is_debug_output(call: &syn::ExprMethodCall) -> bool {
	let method = call.method.to_string();
	if DEBUG_BUILDERS.contains(&method.as_str()) {
		return true;
	}
	if !DEBUG_PARTS.contains(&method.as_str()) {
		return false;
	}
	// Only on a chain that starts at a builder: `MapBuilder::new().field("type", ..)` builds a value.
	let mut receiver = &*call.receiver;
	while let syn::Expr::MethodCall(inner) = receiver {
		if DEBUG_BUILDERS.contains(&inner.method.to_string().as_str()) {
			return true;
		}
		receiver = &inner.receiver;
	}
	false
}

/// Whether a value has a letter in it, not counting the one after a backslash: `"\\t"` is an escape, spelled out.
fn has_letter(value: &str) -> bool {
	let mut chars = value.chars();
	while let Some(c) = chars.next() {
		if c == '\\' {
			chars.next();
		} else if c.is_alphabetic() {
			return true;
		}
	}
	false
}

/// Functions, by the last part of their path, whose string arguments are messages for people.
const MESSAGE_FUNCTIONS: [&str; 1] = ["Err"];
/// The end of a type's name that says its functions build errors (`Error::invalid`, `io::Error::other`), whose string
/// arguments are messages: the counterpart of an exception's constructor.
const ERROR_TYPE_SUFFIX: &str = "Error";

/// Whether a call's string arguments are messages: `Err(..)`, or a function of an error type.
fn is_message_call(func: &syn::Expr) -> bool {
	let syn::Expr::Path(p) = func else { return false };
	let mut segments = p.path.segments.iter().rev();
	let last = segments.next().is_some_and(|s| MESSAGE_FUNCTIONS.contains(&s.ident.to_string().as_str()));
	last || segments.next().is_some_and(|s| s.ident.to_string().ends_with(ERROR_TYPE_SUFFIX))
}

/// Whether a call builds a value rather than doing something with one: a tuple struct or enum variant, such as
/// `Some(..)`, `Ok(..)` or `Mode::Named(..)`, by the capital its path ends with. A literal it wraps is no argument,
/// whether or not the value it builds is passed on.
fn is_constructor(func: &syn::Expr) -> bool {
	let syn::Expr::Path(p) = func else { return false };
	p.path.segments.last().is_some_and(|s| s.ident.to_string().starts_with(char::is_uppercase))
}

/// Macros that read their literals at compile time, as names of environment variables and files or as pieces of
/// another literal: `env!("CARGO_PKG_VERSION")` names no value of the program's.
const COMPILE_TIME_MACROS: [&str; 7] = ["env", "option_env", "include", "include_str", "include_bytes", "concat", "stringify"];

/// Which of a macro's comma-separated arguments is its message, if it has one.
enum Message {
	At(usize),
	/// The logging macros, which may start with `target: "...",` or fields: their first argument that is a lone string.
	FirstString,
}

/// The macro that is a `match` in an expression.
const MATCHES: &str = "matches";

/// The `log` and `tracing` macros.
const LOG_MACROS: [&str; 6] = ["trace", "debug", "info", "warn", "error", "event"];

fn message_of(macro_name: &str) -> Option<Message> {
	match macro_name {
		"format" | "format_args" | "panic" | "unreachable" | "todo" | "unimplemented" | "compile_error" | "anyhow" | "bail" => Some(Message::At(0)),
		"write" | "writeln" | "assert" | "debug_assert" | "ensure" => Some(Message::At(1)),
		"assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne" => Some(Message::At(2)),
		name if TO_STDOUT.contains(&name) || TO_STDERR.contains(&name) => Some(Message::At(0)),
		name if LOG_MACROS.contains(&name) => Some(Message::FirstString),
		_ => None,
	}
}

/// The `const` or `static` a literal is in.
#[derive(Clone)]
struct Definition {
	/// Whether code outside its module can name it (`pub`, `pub(crate)` and the like).
	public: bool,
	/// Whether another crate can, if it can reach it.
	exported: bool,
	/// Whether its whole value is one string literal, so it is a name for that string (an entry in a table isn't).
	named: bool,
	/// Its name, if it is a name for the string that its author chose: a trait chooses its constants' names, and `_` is none.
	name: Option<String>,
}

struct Finder<'a> {
	file: &'a Path,
	/// What other crates can name in the library.
	exports: &'a Exports,
	/// The module being visited in the library: none in a binary, nor where an item has no path of its own, as in a function.
	in_library: Option<Vec<String>>,
	/// The module the file is, and its settings.
	module: Vec<String>,
	settings: Resolved,
	seen: &'a mut BTreeMap<Value, Vec<Place>>,
	/// The `const` or `static` being visited, where every literal is a definition.
	definition: Option<Definition>,
	/// The binary the file is the root of, if it is one.
	binary: Option<PathBuf>,
	/// Inside a statement that isn't itself an `if` or a `match`: a branch there is part of that statement, not a unit.
	nested: bool,
	/// Which parameters of the package's functions are messages.
	messages: &'a MessageParams,
	/// The type of the `impl` being visited, which `Self` stands for.
	owner: Option<String>,
	/// Whether that `impl` is of a trait, which names its constants.
	in_trait_impl: bool,
	/// The function (or other item) being visited.
	scope: usize,
	/// The statement or branch being visited.
	unit: usize,
	/// Just past a branch's head (a match arm's pattern and guard, an `if`'s condition): the next statement, the first of
	/// its body, is in the head's unit; every later one is a unit of its own.
	join_next: bool,
	counters: &'a mut Counters,
}

impl Finder<'_> {
	/// Visit an item in a scope, and a unit, of its own.
	fn in_scope(&mut self, visit: impl FnOnce(&mut Self)) {
		self.counters.scopes += 1;
		let outer = (std::mem::replace(&mut self.scope, self.counters.scopes), std::mem::take(&mut self.nested));
		self.in_unit(false, visit);
		(self.scope, self.nested) = outer;
	}

	/// Visit a statement, or a branch, in a unit of its own. A branch (`join` true) shares it with its body's first statement.
	fn in_unit(&mut self, join: bool, visit: impl FnOnce(&mut Self)) {
		self.counters.units += 1;
		let outer = (std::mem::replace(&mut self.unit, self.counters.units), std::mem::replace(&mut self.join_next, join));
		visit(self);
		(self.unit, self.join_next) = outer;
	}

	/// The path by which other crates name the constant being visited, if they can.
	fn exported_path(&self) -> Option<Vec<String>> {
		let definition = self.definition.as_ref().filter(|d| d.exported)?;
		self.exports.path_of(self.in_library.as_ref()?, definition.name.as_ref()?)
	}

	/// Counts a literal, if it is a string or a byte string and its value is one that is checked.
	fn record(&mut self, literal: &syn::Lit, span: proc_macro2::Span, kind: Kind) {
		let Some(value) = Value::of(literal) else { return };
		let text = value.text();
		if !has_letter(&text) || (!self.settings.whitespace && text.chars().any(char::is_whitespace)) {
			return;
		}
		let kind = if self.definition.is_some() { Kind::Definition } else { kind };
		let start = span.start();
		let place = Place {
			file: self.file.to_owned(),
			line: start.line,
			column: start.column + 1,
			kind,
			scope: self.scope,
			unit: self.unit,
			module: self.module.clone(),
			settings: self.settings,
			public: self.definition.as_ref().is_some_and(|d| d.public),
			named: self.definition.as_ref().is_some_and(|d| d.named),
			name: self.definition.as_ref().and_then(|d| d.name.clone()),
			exported: self.exported_path(),
			binary: self.binary.clone(),
		};
		self.seen.entry(value).or_default().push(place);
	}

	/// An expression passed to a call: a string literal in it is an argument, also inside `&`, `*`, `( )`, `[ ]` and tuples.
	fn argument(&mut self, expr: &syn::Expr) {
		match expr {
			syn::Expr::Lit(literal) => self.record(&literal.lit, literal.lit.span(), Kind::Argument),
			syn::Expr::Reference(r) => self.argument(&r.expr),
			syn::Expr::Unary(syn::ExprUnary { op: syn::UnOp::Deref(_), expr, .. }) => self.argument(expr),
			syn::Expr::Paren(p) => self.argument(&p.expr),
			syn::Expr::Array(a) => a.elems.iter().for_each(|e| self.argument(e)),
			syn::Expr::Tuple(t) => t.elems.iter().for_each(|e| self.argument(e)),
			other => self.visit_expr(other),
		}
	}

	/// Visit a constant or static. `name` is none if a trait chose it, and `vis` if it is the trait's own.
	fn in_definition(&mut self, vis: Option<&syn::Visibility>, name: Option<&syn::Ident>, value: Option<&syn::Expr>, visit: impl FnOnce(&mut Self)) {
		let named = value.is_some_and(is_str_literal);
		let name = name.filter(|_| named).map(ToString::to_string).filter(|name| name != "_");
		let outer = self.definition.replace(Definition { public: vis.is_none_or(is_public), exported: vis.is_some_and(is_exported), named, name });
		visit(self);
		self.definition = outer;
	}

	/// Every string literal among a macro's tokens, as `kind`.
	fn macro_tokens(&mut self, tokens: proc_macro2::TokenStream, kind: Kind) {
		for token in tokens {
			match token {
				proc_macro2::TokenTree::Literal(literal) => {
					let span = literal.span();
					self.record(&syn::Lit::new(literal), span, kind);
				}
				proc_macro2::TokenTree::Group(group) => self.macro_tokens(group.stream(), kind),
				proc_macro2::TokenTree::Ident(_) | proc_macro2::TokenTree::Punct(_) => {}
			}
		}
	}
}

/// A macro's arguments: its tokens, split at the commas outside any brackets.
fn split_arguments(tokens: proc_macro2::TokenStream) -> Vec<proc_macro2::TokenStream> {
	let mut arguments = vec![proc_macro2::TokenStream::new()];
	for token in tokens {
		match &token {
			proc_macro2::TokenTree::Punct(p) if p.as_char() == ',' => arguments.push(proc_macro2::TokenStream::new()),
			_ => arguments.last_mut().expect("arguments starts with one, and only grows").extend([token]),
		}
	}
	arguments
}

/// Whether an expression is a string or byte string literal, also behind `&`, `*` (`*b"PACK"` is an array) or `( )`. Only one of those, passed straight to a message
/// parameter, is a label: anything else there (a map, a call) still holds values of its own.
fn is_str_literal(expr: &syn::Expr) -> bool {
	match expr {
		syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(_) | syn::Lit::ByteStr(_), .. }) => true,
		syn::Expr::Reference(r) => is_str_literal(&r.expr),
		syn::Expr::Unary(syn::ExprUnary { op: syn::UnOp::Deref(_), expr, .. }) => is_str_literal(expr),
		syn::Expr::Paren(p) => is_str_literal(&p.expr),
		_ => false,
	}
}

/// A macro's name, its arguments, and how many of those come before its message: all of them, if it has none. The
/// message, and what is formatted into it, are text for people.
fn macro_arguments(mac: &syn::Macro) -> (String, Vec<proc_macro2::TokenStream>, usize) {
	let name = mac.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default();
	let arguments = split_arguments(mac.tokens.clone());
	let message = match message_of(&name) {
		Some(Message::At(i)) => Some(i),
		Some(Message::FirstString) => arguments.iter().position(is_lone_string),
		None => None,
	};
	let counted = message.unwrap_or(arguments.len());
	(name, arguments, counted)
}

/// Whether an argument is one string literal, as a macro's message is. A byte string can't be one.
fn is_lone_string(argument: &proc_macro2::TokenStream) -> bool {
	let mut tokens = argument.clone().into_iter();
	matches!((tokens.next(), tokens.next()), (Some(proc_macro2::TokenTree::Literal(l)), None) if matches!(syn::Lit::new(l.clone()), syn::Lit::Str(_)))
}

impl<'ast> Visit<'ast> for Finder<'_> {
	fn visit_attribute(&mut self, _: &'ast syn::Attribute) {}

	fn visit_lit(&mut self, literal: &'ast syn::Lit) {
		self.record(literal, literal.span(), Kind::Elsewhere);
	}

	fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
		self.visit_expr(&call.func);
		if is_message_call(&call.func) {
			return;
		}
		// A value wrapped (`Some("hard")`, `Ok("x")`, `Mode::Named("x")`) is built, not passed.
		if is_constructor(&call.func) {
			call.args.iter().for_each(|arg| self.visit_expr(arg));
			return;
		}
		let path = match &*call.func {
			syn::Expr::Path(p) => Some(&p.path),
			_ => None,
		};
		for (i, arg) in call.args.iter().enumerate() {
			let label = is_str_literal(arg) && path.is_some_and(|path| self.messages.call(path, call.args.len(), i, self.owner.as_deref()));
			if !label {
				self.argument(arg);
			}
		}
	}

	fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
		self.visit_expr(&call.receiver);
		if MESSAGE_METHODS.contains(&call.method.to_string().as_str()) || is_debug_output(call) {
			return;
		}
		for (i, arg) in call.args.iter().enumerate() {
			if !(is_str_literal(arg) && self.messages.method(&call.receiver, &call.method, call.args.len(), i)) {
				self.argument(arg);
			}
		}
	}

	fn visit_macro(&mut self, mac: &'ast syn::Macro) {
		let (name, arguments, counted) = macro_arguments(mac);
		if COMPILE_TIME_MACROS.contains(&name.as_str()) {
			return;
		}
		for (i, argument) in arguments.into_iter().take(counted).enumerate() {
			// `matches!(x, "a" | "b")` is a match: its patterns and guard are match arms, not arguments.
			let kind = if name == MATCHES && i > 0 { Kind::Elsewhere } else { Kind::Argument };
			self.macro_tokens(argument, kind);
		}
	}

	fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
		let outer = (self.owner.take(), std::mem::replace(&mut self.in_trait_impl, item.trait_.is_some()));
		self.owner = match &*item.self_ty {
			syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
			_ => None,
		};
		visit::visit_item_impl(self, item);
		(self.owner, self.in_trait_impl) = outer;
	}

	// Statements and branches, for the "statement" proximity. A branch's head (a match arm's pattern and guard, an `if`'s
	// condition) is one unit with what it leads to: an arm's expression, or the first statement of its block. So
	// `_ if a.starts_with("--x") => value("--x")` is one however the formatter breaks its lines, but two statements in
	// one arm (declaring a flag, then looking it up) are two.
	fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
		// An `if` or `match` that is the statement splits into its branches; one inside another statement (`let name = if
		// get("Name").is_empty() { .. } else { get("Name") };`) is part of that one statement.
		if self.nested {
			// A block inside that other statement (an `if`'s, a closure's) is still part of it.
			visit::visit_stmt(self, stmt);
			return;
		}
		let control = matches!(stmt, syn::Stmt::Expr(syn::Expr::If(_) | syn::Expr::Match(_), _));
		let visit = |f: &mut Self| {
			let outer = std::mem::replace(&mut f.nested, !control);
			visit::visit_stmt(f, stmt);
			f.nested = outer;
		};
		if std::mem::take(&mut self.join_next) {
			visit(self);
		} else {
			self.in_unit(false, visit);
		}
	}

	fn visit_arm(&mut self, arm: &'ast syn::Arm) {
		if self.nested {
			visit::visit_arm(self, arm);
		} else {
			self.in_unit(true, |f| visit::visit_arm(f, arm));
		}
	}

	fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
		if self.nested {
			visit::visit_expr_if(self, e);
			return;
		}
		self.in_unit(true, |f| {
			f.visit_expr(&e.cond);
			f.visit_block(&e.then_branch);
		});
		if let Some((_, otherwise)) = &e.else_branch {
			match &**otherwise {
				// `else if` is a branch of its own.
				syn::Expr::If(_) => self.visit_expr(otherwise),
				block => self.in_unit(true, |f| f.visit_expr(block)),
			}
		}
	}

	/// `extern "C"` names an ABI, not a value.
	fn visit_abi(&mut self, _: &'ast syn::Abi) {}

	fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
		self.in_definition(Some(&item.vis), Some(&item.ident), Some(&item.expr), |f| visit::visit_item_const(f, item));
	}

	fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
		self.in_definition(Some(&item.vis), Some(&item.ident), Some(&item.expr), |f| visit::visit_item_static(f, item));
	}

	fn visit_impl_item_const(&mut self, item: &'ast syn::ImplItemConst) {
		let name = (!self.in_trait_impl).then_some(&item.ident);
		self.in_definition(Some(&item.vis), name, Some(&item.expr), |f| visit::visit_impl_item_const(f, item));
	}

	fn visit_trait_item_const(&mut self, item: &'ast syn::TraitItemConst) {
		self.in_definition(None, None, item.default.as_ref().map(|(_, value)| value), |f| visit::visit_trait_item_const(f, item));
	}

	fn visit_item(&mut self, item: &'ast syn::Item) {
		if is_test(item_attrs(item)) {
			return;
		}
		let outer = self.in_library.clone();
		match item {
			syn::Item::Const(_) | syn::Item::Static(_) => {}
			syn::Item::Mod(inner) => self.in_library.iter_mut().for_each(|path| path.push(inner.ident.to_string())),
			_ => self.in_library = None,
		}
		// An item holding items gives each its own scope; any other item is a scope of its own.
		match item {
			syn::Item::Mod(_) | syn::Item::Impl(_) | syn::Item::Trait(_) | syn::Item::ForeignMod(_) => visit::visit_item(self, item),
			_ => self.in_scope(|f| visit::visit_item(f, item)),
		}
		self.in_library = outer;
	}

	fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
		self.in_scope(|f| visit::visit_trait_item(f, item));
	}

	fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
		if !is_test(impl_item_attrs(item)) {
			self.in_scope(|f| visit::visit_impl_item(f, item));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn findings_with(files: &[(&str, &str)], package: Settings, modules: Vec<(&str, Settings)>) -> Findings {
		let parsed: Vec<Source> =
			files.iter().map(|(path, text)| Source { path: PathBuf::from(path), text: (*text).to_owned(), syntax: syn::parse_file(text).unwrap() }).collect();
		let policy = Policy::new(package, modules.into_iter().map(|(path, s)| (path.to_owned(), s)).collect());
		findings(Path::new(""), &parsed, &policy)
	}

	/// The values reported in these files, each given as its path in the package and its source, by these settings. A
	/// string is under its text, and a byte string as it is written, `b"..."`.
	fn check_with(files: &[(&str, &str)], package: Settings, modules: Vec<(&str, Settings)>) -> BTreeMap<String, Finding> {
		let values = findings_with(files, package, modules).values;
		let name = |value: Value| if let Value::Text(text) = value { text } else { value.to_string() };
		values.into_iter().map(|(value, finding)| (name(value), finding)).collect()
	}

	/// The values reported in these files, by the default settings.
	fn check(files: &[(&str, &str)]) -> BTreeMap<String, Finding> {
		check_with(files, Settings::default(), Vec::new())
	}

	/// The constants reported in these files, by these settings: each one's name and value, and how often it is defined.
	fn constants_with(files: &[(&str, &str)], package: Settings, modules: Vec<(&str, Settings)>) -> Vec<(String, usize)> {
		let constants = findings_with(files, package, modules).constants;
		constants.into_iter().map(|((value, name), finding)| (format!("{name} = {value}"), finding.places.len())).collect()
	}

	fn constants(files: &[(&str, &str)]) -> Vec<(String, usize)> {
		constants_with(files, Settings::default(), Vec::new())
	}

	fn at(proximity: Proximity) -> Settings {
		Settings { proximity: Some(proximity), ..Settings::default() }
	}

	#[test]
	fn a_value_passed_from_two_functions_is_reported() {
		let found = check(&[("src/a.rs", "fn put() { set(\"allow-ff\"); }\nfn get() { read(\"allow-ff\"); }")]);
		assert!(found["allow-ff"].as_argument && found["allow-ff"].level == Level::Deny);
	}

	#[test]
	fn a_value_written_twice_in_one_function_is_reported() {
		let found = check(&[("src/a.rs", "fn parse(a: &str) { if let Some(v) = a.strip_prefix(\"--abbrev=\") {} match a { \"--abbrev=\" => {}, _ => {} } }")]);
		assert_eq!(found["--abbrev="].level, Level::Deny);
	}

	#[test]
	fn a_value_never_passed_is_reported_too() {
		let twice = [("src/a.rs", "fn a(v: &str) -> bool { v == \"yes\" }\nfn b(v: &str) -> bool { v == \"yes\" }")];
		let found = check(&twice);
		assert!(!found["yes"].as_argument && found["yes"].level == Level::Deny);
		// The elsewhere level lowers it, or turns it off.
		let warn = Settings { elsewhere: Some(Level::Warn), ..Settings::default() };
		assert_eq!(check_with(&twice, warn, Vec::new())["yes"].level, Level::Warn);
		let allow = Settings { elsewhere: Some(Level::Allow), ..Settings::default() };
		assert!(check_with(&twice, allow, Vec::new()).is_empty());
	}

	#[test]
	fn two_arguments_in_one_function_are_reported() {
		let found = check(&[("src/a.rs", "fn run(rest: &[&str]) {\nlet a = parse(rest, &[(\"allow-http\", 0)]);\nif a.has(\"allow-http\") {}\n}")]);
		assert_eq!(found["allow-http"].level, Level::Deny);
	}

	#[test]
	fn the_statement_proximity_reads_one_statement_together_however_it_is_wrapped() {
		let statement = |text: &str| check_with(&[("src/a.rs", text)], at(Proximity::Statement), Vec::new());
		// A match arm and its guard, broken over lines the way rustfmt does.
		let arm = "fn parse(arg: &str) { match arg {\n_ if arg.starts_with(\"--date\") =>\n{ value(\"--date\"); }\n_ => {} } }";
		assert!(statement(arm).is_empty());
		// By default nothing is close: the same arm is reported.
		assert!(check(&[("src/a.rs", arm)]).contains_key("--date"));
		// An `if`'s condition and its block.
		let branch = "fn parse(arg: &str) {\nif arg.starts_with(\"--author\") {\nvalue(\"--author\");\n}\n}";
		assert!(statement(branch).is_empty());
		// Two statements are two.
		let two = "fn run() {\nlet a = parse(&[(\"allow-http\", 0)]);\nlet b = a.has(\"allow-http\");\n}";
		assert!(statement(two).contains_key("allow-http"));
		// Two statements in one arm are two as well: declaring a flag, then looking it up.
		let arm_of_two = "fn run(cmd: &str) { match cmd { \"log\" => {\nlet a = parse(&[(\"oldest\", 0)]);\nquery(!a.has(\"oldest\"));\n} _ => {} } }";
		assert!(statement(arm_of_two).contains_key("oldest"));
	}

	#[test]
	fn proximity_widens_what_is_read_together() {
		let two_functions = [("src/cli/a.rs", "fn put() { set(\"allow-ff\"); }\nfn get() { read(\"allow-ff\"); }")];
		assert!(check_with(&two_functions, at(Proximity::Statement), Vec::new()).contains_key("allow-ff"));
		assert!(check_with(&two_functions, at(Proximity::Function), Vec::new()).contains_key("allow-ff"));
		assert!(check_with(&two_functions, at(Proximity::File), Vec::new()).is_empty());
		let two_files = [("src/cli/a.rs", "fn put() { set(\"allow-ff\"); }"), ("src/cli/b.rs", "fn get() { read(\"allow-ff\"); }")];
		assert!(check_with(&two_files, at(Proximity::File), Vec::new()).contains_key("allow-ff"));
		assert!(check_with(&two_files, at(Proximity::Module), Vec::new()).is_empty());
		let two_modules = [("src/cli.rs", "fn put() { set(\"allow-ff\"); }"), ("src/odb.rs", "fn get() { read(\"allow-ff\"); }")];
		assert!(check_with(&two_modules, at(Proximity::Module), Vec::new()).contains_key("allow-ff"));
		assert!(check_with(&two_modules, at(Proximity::Crate), Vec::new()).is_empty());
		assert!(Proximity::parse("line").is_err() && Proximity::parse("module").is_ok() && Proximity::parse("none").is_ok());
	}

	#[test]
	fn a_constant_is_never_close() {
		let found = check_with(&[("src/a.rs", "const KEY: &str = \"allow-ff\"; fn a() { set(\"allow-ff\"); }")], at(Proximity::Crate), Vec::new());
		assert!(found.contains_key("allow-ff"));
	}

	#[test]
	fn a_module_table_covers_its_module_and_those_inside_it() {
		let files =
			[("src/cli/log.rs", "fn a() { set(\"-n\"); }\nfn b() { read(\"-n\"); }"), ("src/odb.rs", "fn c() { set(\"HEAD\"); }\nfn d() { read(\"HEAD\"); }")];
		let warn = Settings { level: Some(Level::Warn), ..Settings::default() };
		let found = check_with(&files, Settings::default(), vec![("cli", warn)]);
		assert_eq!(found["-n"].level, Level::Warn);
		assert_eq!(found["HEAD"].level, Level::Deny);
		// The longer path wins, for what it sets; `crate::` is optional.
		let deny = Settings { level: Some(Level::Deny), ..Settings::default() };
		assert_eq!(check_with(&files, Settings::default(), vec![("cli", warn), ("crate::cli::log", deny)])["-n"].level, Level::Deny);
		// "allow" leaves the module's literals out altogether.
		let allow = Settings { level: Some(Level::Allow), ..Settings::default() };
		assert!(!check_with(&files, Settings::default(), vec![("cli", allow)]).contains_key("-n"));
		// A value across modules takes the most severe level.
		let across = [("src/cli/log.rs", "fn a() { set(\"pack\"); }"), ("src/odb.rs", "fn c() { read(\"pack\"); }")];
		assert_eq!(check_with(&across, Settings::default(), vec![("cli", warn)])["pack"].level, Level::Deny);
	}

	#[test]
	fn the_report_leads_with_what_makes_it_an_error() {
		let files =
			[("src/cli/log.rs", "fn a() { set(\"-n\"); }\nfn b() { read(\"-n\"); }"), ("src/cli/clone.rs", "fn c(a: &str) { match a { \"-n\" => {}, _ => {} } }")];
		let found = check(&files);
		let (shown, rest) = found["-n"].triggering();
		assert_eq!((shown.len(), rest.len()), (2, 1));
	}

	#[test]
	fn arrays_passed_on_stay_arguments() {
		let found = check(&[("src/a.rs", "fn a() { c.args([\"--all\"]); }\nfn b() { d.args(vec![\"--all\"]); }")]);
		assert!(found["--all"].as_argument);
	}

	#[test]
	fn a_wrapped_value_is_not_an_argument() {
		let found = check(&[("src/a.rs", "fn name() -> Option<&'static str> { Some(\"hard\") }\nfn is(a: &str) -> bool { a == \"hard\" }")]);
		assert!(!found["hard"].as_argument);
		// Nor when the value it builds is passed on.
		let found = check(&[("src/a.rs", "fn one() { f(Some(\"hard\")); }\nfn two() { g(Some(\"hard\")); }")]);
		assert!(!found["hard"].as_argument && found["hard"].level == Level::Deny);
	}

	#[test]
	fn compile_time_macros_are_not_counted() {
		let found = check(&[("src/a.rs", "fn a() { f(env!(\"CARGO_PKG_VERSION\")); }\nfn b() { g(env!(\"CARGO_PKG_VERSION\")); }")]);
		assert!(found.is_empty());
	}

	#[test]
	fn debug_output_is_not_counted() {
		let debug = "fn fmt(&self, f: &mut Formatter) -> Result { f.debug_struct(\"Diff\").field(\"myers\", &self.myers).finish() }";
		let found = check(&[("src/a.rs", debug), ("src/b.rs", "fn x() { set(\"myers\"); }")]);
		assert!(found.is_empty());
		// A builder of a value is not one: these are keys.
		let found = check(&[("src/a.rs", "fn a() { MapBuilder::new().field(\"type\", 1); }\nfn b() { get(\"type\"); }")]);
		assert!(found.contains_key("type"));
	}

	#[test]
	fn an_escape_spelled_out_has_no_letter() {
		let found = check(&[("src/a.rs", "fn a() { f(\"\\\\t\"); }\nfn b() { g(\"\\\\t\"); }")]);
		assert!(found.is_empty());
	}

	#[test]
	fn one_argument_with_its_other_uses_in_other_files_is_an_error() {
		let found = check(&[("src/a.rs", "fn quiet() { f(\"-q\"); }"), ("src/b.rs", "fn parse(a: &str) { match a { \"-q\" => {}, _ => {} } }")]);
		assert!(found["-q"].as_argument && found["-q"].level == Level::Deny);
	}

	#[test]
	fn a_label_is_not_counted() {
		let found = check(&[(
			"src/a.rs",
			"fn check(fmt: &str) -> Result<(), Error> { Err(Error::invalid(format!(\"{fmt} is bad\"))) }\nfn a() { check(\"JSON\"); }\nfn b() { check(\"JSON\"); }",
		)]);
		assert!(found.is_empty());
	}

	#[test]
	fn an_unused_parameter_is_not_a_message() {
		let found = check(&[("src/a.rs", "fn set(_key: &str) {}\nfn a() { set(\"allow-ff\"); }\nfn b() { set(\"allow-ff\"); }")]);
		assert!(found["allow-ff"].as_argument);
	}

	#[test]
	fn a_parameter_passed_through_a_call_into_a_log_is_a_value() {
		let found = check(&[(
			"src/a.rs",
			"fn store(item: &str) { println!(\"{}\", to_json(item)); }\nfn a() { store(\"originalEventId\"); }\nfn b() { store(\"originalEventId\"); }",
		)]);
		assert!(found["originalEventId"].as_argument);
	}

	#[test]
	fn module_paths_come_from_files() {
		let module = |file: &str| module_of(Path::new("pkg"), Path::new(file)).join("::");
		assert_eq!(module("pkg/src/lib.rs"), "");
		assert_eq!(module("pkg/src/cli.rs"), "cli");
		assert_eq!(module("pkg/src/cli/mod.rs"), "cli");
		assert_eq!(module("pkg/src/cli/log.rs"), "cli::log");
		assert_eq!(module("pkg/src/bin/tool.rs"), "");
	}
	#[test]
	fn a_literal_beside_a_constant_it_could_use_is_reported() {
		let files = [("src/refs.rs", "pub const HEAD: &str = \"HEAD\";"), ("src/log.rs", "fn a() { resolve(\"HEAD\"); }")];
		assert_eq!(check(&files)["HEAD"].level, Level::Deny);
		// Passed on or not.
		let compared = [("src/refs.rs", "pub const HEAD: &str = \"HEAD\";"), ("src/log.rs", "fn a(r: &str) -> bool { r == \"HEAD\" }")];
		assert_eq!(check(&compared)["HEAD"].level, Level::Deny);
		// A private constant of another module is no name the literal could use: the literal is used once.
		let private = [("src/speech.rs", "const ESPEAK_WAV: &str = \"-w\";"), ("src/awake.rs", "fn a() { run(\"-w\"); }")];
		assert!(!check(&private).contains_key("-w"), "caffeinate's -w is used once");
		// In its own module, or one inside it, it is.
		let inside = [("src/speech.rs", "const WAV: &str = \"-w\";"), ("src/speech/espeak.rs", "fn a() { run(\"-w\"); }")];
		assert_eq!(check(&inside)["-w"].level, Level::Deny);
	}

	#[test]
	fn a_label_needs_a_call_that_reaches_the_package() {
		let note = "struct S;\nimpl S { fn note(&self, what: &str) { println!(\"{what}\"); } }\nfn read(what: &str) { println!(\"{what}\"); }\n";
		// On self, or by its own path: labels.
		let ours = format!(
			"{note}impl S {{ fn a(&self) {{ self.note(\"JSON\"); }}\nfn b(&self) {{ self.note(\"JSON\"); }} }}\nfn c() {{ read(\"x.toml\"); }}\nfn d() {{ crate::read(\"x.toml\"); }}"
		);
		assert!(check(&[("src/a.rs", &ours)]).is_empty());
		// On anything else, or through another crate's path, no telling: values.
		let theirs = format!(
			"{note}fn a(v: &mut Vec<&str>) {{ v.note(\"JSON\"); }}\nfn b(v: &mut Vec<&str>) {{ v.note(\"JSON\"); }}\nfn c() {{ fs::read(\"x.toml\"); }}\nfn d() {{ fs::read(\"x.toml\"); }}"
		);
		let found = check(&[("src/a.rs", &theirs)]);
		assert!(found.contains_key("JSON") && found.contains_key("x.toml"));
	}
	#[test]
	fn a_binarys_constant_is_no_name_the_library_can_use() {
		// main.rs is a crate of its own: the library can't name its flags.
		let files = [("src/main.rs", "mod flags { pub const DNS: &str = \"dns\"; }"), ("src/events.rs", "fn a() { write(\"dns\"); }")];
		assert!(!check(&files).contains_key("dns"), "the library's one literal is just a value used once");
		// The binary can name the library's public constants.
		let files = [("src/refs.rs", "pub const HEAD: &str = \"HEAD\";"), ("src/main.rs", "fn a() { resolve(\"HEAD\"); }")];
		assert_eq!(check(&files)["HEAD"].level, Level::Deny);
	}

	#[test]
	fn a_branch_inside_another_statement_is_part_of_it() {
		let let_if = "fn a(get: fn(&str) -> &str) {\nlet name = if get(\"Name\").is_empty() {\n\"(unnamed)\"\n} else {\nget(\"Name\")\n};\n}";
		assert!(check_with(&[("src/a.rs", let_if)], at(Proximity::Statement), Vec::new()).is_empty());
	}
	#[test]
	fn an_entry_in_a_table_is_no_name_for_the_string() {
		let files = [("src/etw.rs", "pub const NAMES: &[(&str, u32)] = &[(\"dns\", 1)];"), ("src/traffic.rs", "fn a() { write(\"dns\"); }")];
		assert!(!check(&files).contains_key("dns"));
	}

	#[test]
	fn a_constant_defined_twice_is_reported() {
		let home = "const HOME: &str = \"HOME\";";
		// Private to each file, and used only by name.
		assert_eq!(constants(&[("src/a.rs", home), ("src/b.rs", home), ("src/c/d.rs", home)]), [("HOME = \"HOME\"".to_owned(), 3)]);
		// A static, one in a function, and an inherent associated constant, as the same bytes spelled another way.
		let forms = "static HOME: &str = r\"HOME\"; fn f() { const HOME: &str = \"\\x48OME\"; } impl S { pub const HOME: &str = \"HOME\"; }";
		assert_eq!(constants(&[("src/a.rs", forms)]), [("HOME = \"HOME\"".to_owned(), 3)]);
		// A value with no other literal isn't a repeated value too.
		assert!(check(&[("src/a.rs", home), ("src/b.rs", home)]).is_empty());
		// One literal that could use neither is no repeated value, and the constants are still reported.
		let with_literal = [("src/a.rs", home), ("src/b.rs", home), ("src/c.rs", "fn f() { var(\"HOME\"); }")];
		assert!(check(&with_literal).is_empty());
		assert_eq!(constants(&with_literal), [("HOME = \"HOME\"".to_owned(), 2)]);
	}

	#[test]
	fn constants_that_differ_in_name_or_value_are_not() {
		let names = [("src/a.rs", "pub const METADATA: &str = \"metadata\";"), ("src/b.rs", "pub const TABLE: &str = \"metadata\";")];
		assert!(constants(&names).is_empty() && check(&names).is_empty());
		assert!(constants(&[("src/a.rs", "const NAME: &str = \"log\";"), ("src/b.rs", "const NAME: &str = \"diff\";")]).is_empty());
		// Only a constant whose whole value is the string is a name for it, and `_` isn't one.
		let table = "const FLAGS: &[&str] = &[\"--all\"];";
		assert!(constants(&[("src/a.rs", table), ("src/b.rs", table)]).is_empty());
		assert!(constants(&[("src/a.rs", "const _: &str = \"x\"; const _: &str = \"x\";")]).is_empty());
	}

	#[test]
	fn a_constant_a_trait_names_is_not_counted() {
		let text =
			"trait Command { const NAME: &str = \"log\"; }\nimpl Command for A { const NAME: &str = \"log\"; }\nimpl Command for B { const NAME: &str = \"log\"; }";
		assert!(constants(&[("src/a.rs", text)]).is_empty());
		// One defined by a function inside such an impl is its author's.
		let inner = "impl Command for A { fn run() { const KEY: &str = \"log\"; } fn stop() { const KEY: &str = \"log\"; } }";
		assert_eq!(constants(&[("src/a.rs", inner)]).len(), 1);
	}

	#[test]
	fn repeated_constants_keep_the_exemptions() {
		for value in ["\", \"", "\"two words\"", "b\"\\0\""] {
			let text = format!("const X: &str = {value};");
			assert!(constants(&[("src/a.rs", &text), ("src/b.rs", &text)]).is_empty(), "{value}");
		}
		let test = "const HOME: &str = \"HOME\"; #[cfg(test)] mod tests { const HOME: &str = \"HOME\"; }";
		assert!(constants(&[("src/a.rs", test)]).is_empty());
		let two = [("src/cli/a.rs", "const HOME: &str = \"HOME\";"), ("src/cli/b.rs", "const HOME: &str = \"HOME\";")];
		let allow = Settings { level: Some(Level::Allow), ..Settings::default() };
		assert!(constants_with(&two, Settings::default(), vec![("cli::a", allow)]).is_empty());
	}

	#[test]
	fn repeated_constants_have_the_elsewhere_level_and_are_never_close() {
		let two = [("src/a.rs", "fn f() { const HOME: &str = \"HOME\"; }\nfn g() { const HOME: &str = \"HOME\"; }")];
		assert_eq!(constants_with(&two, at(Proximity::Crate), Vec::new()).len(), 1);
		let level = |settings| findings_with(&two, settings, Vec::new()).constants.into_values().next().map(|f| f.level);
		assert_eq!(level(Settings::default()), Some(Level::Deny));
		assert_eq!(level(Settings { elsewhere: Some(Level::Warn), ..Settings::default() }), Some(Level::Warn));
		assert_eq!(level(Settings { elsewhere: Some(Level::Allow), ..Settings::default() }), None);
	}

	#[test]
	fn byte_strings_are_checked_like_strings() {
		// Raw or escaped, passed on or compared.
		let found = check(&[("src/a.rs", "fn a() { put(b\"tree\"); }\nfn b(k: &[u8]) -> bool { k == br\"tree\" }\nfn c() { put(*b\"\\x74ree\"); }")]);
		let tree = &found["b\"tree\""];
		assert!(tree.as_argument && tree.level == Level::Deny);
		assert_eq!(tree.places.iter().filter(|p| p.kind == Kind::Argument).count(), 2);
		// Beside a constant, as a slice or an array.
		let named = [("src/a.rs", "pub const MAGIC: [u8; 4] = *b\"PACK\";"), ("src/b.rs", "fn a(k: &[u8]) -> bool { k == b\"PACK\" }")];
		assert!(check(&named).contains_key("b\"PACK\""));
		let twice = [("src/a.rs", "const MAGIC: &[u8; 4] = b\"PACK\";"), ("src/b.rs", "const MAGIC: [u8; 4] = *b\"PACK\";")];
		assert_eq!(constants(&twice), [("MAGIC = b\"PACK\"".to_owned(), 2)]);
		// In a macro's arguments.
		assert!(check(&[("src/a.rs", "fn a() { f(vec![b\"tree\"]); }\nfn b() { assert_eq!(x, b\"tree\"); }")])["b\"tree\""].as_argument);
		// With no letter, or with whitespace.
		assert!(check(&[("src/a.rs", "fn a() { f(b\"\\0\"); f(b\"\\0\"); f(b\"tree \"); f(b\"tree \"); }")]).is_empty());
	}

	#[test]
	fn a_byte_string_is_not_the_string_with_its_characters() {
		assert!(check(&[("src/a.rs", "fn a() { f(\"tree\"); }\nfn b() { g(b\"tree\"); }")]).is_empty());
		assert!(check(&[("src/a.rs", "pub const TREE: &str = \"tree\";\nfn b() { g(b\"tree\"); }")]).is_empty());
		assert!(constants(&[("src/a.rs", "const TREE: &str = \"tree\";"), ("src/b.rs", "const TREE: &[u8] = b\"tree\";")]).is_empty());
	}

	#[test]
	fn bytes_that_are_not_utf_8_match_only_themselves() {
		let found = check(&[("src/a.rs", "fn a() { f(b\"\\xfftOc\"); }\nfn b() { g(b\"\\xfftOc\"); }\nfn c() { g(b\"\\xfetOc\"); }")]);
		assert_eq!(found.keys().collect::<Vec<_>>(), ["b\"\\xfftOc\""]);
		assert_eq!(found["b\"\\xfftOc\""].places.len(), 2);
	}

	#[test]
	fn a_byte_string_in_a_message_is_not_counted() {
		let label = "fn check(what: &[u8]) -> Result<(), Error> { Err(Error::invalid(what)) }\nfn a() { check(b\"JSON\"); }\nfn b() { check(b\"JSON\"); }";
		assert!(check(&[("src/a.rs", label)]).is_empty());
		assert!(check(&[("src/a.rs", "fn a() { Err(b\"gone\") }\nfn b() { println!(\"{:?}\", b\"gone\"); }")]).is_empty());
	}
}
