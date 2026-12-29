//! `cargo black`: keeps a Rust project on the black standards.
//!
//! `sync` writes the standards into a project; `check` fails if the project has drifted from them, isn't formatted, or
//! has a warning. The standards are compiled in, so a project gets a fixed version of them, recorded in its
//! Cargo.toml, which only changes when it syncs with a newer cargo-black.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use toml_edit::{DocumentMut, Item, Key, Table};

use comments::Tails;
use console::Console;
use magic_strings::across_packages::{self, Package};
use report::{Check, Report};
use targets::Installed;

mod comments;
mod console;
mod discards;
mod lossy_bytes;
mod magic_strings;
mod prints;
mod reasons;
mod report;
mod sources;
mod targets;
mod unbounded_reads;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The setting in which sync records it.
const VERSION_KEY: &str = "version";
const LINTS: &str = include_str!("../standards/lints.toml");
const VSCODE_SETTINGS: &str = include_str!("../standards/vscode-settings.json");

/// Files cargo black owns outright, by their path in a project: sync overwrites them, and check fails if they differ.
const OWNED: [(&str, &str); 3] = [
	("rustfmt.toml", include_str!("../standards/rustfmt.toml")),
	("clippy.toml", include_str!("../standards/clippy.toml")),
	(".editorconfig", include_str!("../standards/editorconfig")),
];

const USAGE: &str = "usage: cargo black <sync|check>
  sync   write the standards into this project: rustfmt.toml, clippy.toml, .editorconfig, the lints in Cargo.toml,
         and .vscode/settings.json if there is none
  check  fail if any of those differ from the standards, if cargo fmt would change anything, if cargo clippy warns
         (for each of the targets the project lists, if it does), or if a package's non-test code has a string or byte
         string value in two literals, the same constant defined twice (magic-strings), a result discarded without
         `let _ =`, a print, a read with no limit (unbounded-reads), or lossy text turned back into bytes (lossy-bytes)
         --warnings  also list the findings that only warn, not just how many there are";
/// The `check` flag that lists the findings that only warn.
const WARNINGS_FLAG: &str = "--warnings";

fn main() -> ExitCode {
	// Cargo runs `cargo black x` as `cargo-black black x`.
	let args: Vec<String> = std::env::args().skip(1).skip_while(|a| a == "black").collect();
	let (mut out, mut err) = (io::stdout(), io::stderr());
	let mut console = Console::new(&mut out, &mut err);
	match run(&args, &mut console) {
		Ok(code) => code,
		Err(message) => {
			#[expect(clippy::let_underscore_must_use, reason = "standard error is the last place to report to; the exit code still says it failed")]
			let _ = console.error(format_args!("cargo black: {message}"));
			ExitCode::FAILURE
		}
	}
}

fn run(args: &[String], console: &mut Console) -> Result<ExitCode, String> {
	let passed = match args.first().map(String::as_str) {
		Some("sync") => sync(console)?,
		Some("check") => match args.get(1).map(String::as_str) {
			None => check(false, console)?,
			Some(WARNINGS_FLAG) => check(true, console)?,
			Some(_) => return usage(console),
		},
		Some("--version" | "-V") => {
			console.out(format_args!("cargo-black {VERSION}"))?;
			true
		}
		_ => return usage(console),
	};
	Ok(if passed { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// Says how to run cargo black, to someone who ran it some other way.
fn usage(console: &mut Console) -> Result<ExitCode, String> {
	console.error(USAGE)?;
	Ok(ExitCode::from(2))
}

/// A file as the standards want it.
struct Wanted {
	path: PathBuf,
	contents: String,
}

impl Wanted {
	fn is_current(&self) -> Result<bool, String> {
		Ok(read_if_there(&self.path)?.is_some_and(|existing| existing == self.contents))
	}
}

/// The file's contents, or None if there is no such file.
fn read_if_there(path: &Path) -> Result<Option<String>, String> {
	// no limit: the files of the project it is run on, whose build scripts and macros cargo black is about to run anyway.
	match fs::read_to_string(path) {
		Ok(text) => Ok(Some(text)),
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
		Err(e) => Err(format!("reading {}: {e}", path.display())),
	}
}

/// The file's contents; a missing file is an error.
fn read(path: &Path) -> Result<String, String> {
	read_if_there(path)?.ok_or_else(|| format!("{} doesn't exist", path.display()))
}

/// Writes the file and says so.
fn write(path: &Path, contents: &str, console: &mut Console) -> Result<(), String> {
	fs::write(path, contents).map_err(|e| format!("writing {}: {e}", path.display()))?;
	console.out(format_args!("wrote {}", path.display()))?;
	Ok(())
}

fn sync(console: &mut Console) -> Result<bool, String> {
	let workspace = Workspace::find()?;
	for wanted in workspace.wanted_files()? {
		if !wanted.is_current()? {
			write(&wanted.path, &wanted.contents, console)?;
		}
	}
	sync_vscode(&workspace.root, console)?;
	Ok(true)
}

/// `list_warnings`: list the findings that only warn, not just count them.
fn check(list_warnings: bool, console: &mut Console) -> Result<bool, String> {
	let workspace = Workspace::find()?;
	let mut ok = true;
	if let Some(recorded) = workspace.recorded_version()?
		&& recorded != VERSION
	{
		console.error(format_args!("this project is on black-rust {recorded}, and this cargo-black is {VERSION}:"))?;
		console.error(format_args!("  install {recorded} (cargo install --git https://github.com/Brendan-Black/black-rust --tag v{recorded}),"))?;
		console.error(format_args!("  or move the project to {VERSION} with cargo black sync"))?;
		return Ok(false);
	}
	let manifest = workspace.root.join(MANIFEST);
	let manifest = manifest.to_str().ok_or("the workspace path isn't UTF-8")?;
	let toolchain = Installed { manifest };
	let targets = targets::Plan::of(workspace.targets()?, &toolchain)?;
	for wanted in workspace.wanted_files()? {
		if !wanted.is_current()? {
			console.error(format_args!("{} isn't what the standards say: run cargo black sync", wanted.path.display()))?;
			ok = false;
		}
	}
	ok &= cargo(manifest, &["fmt", "--all", "--check"])?;
	ok &= targets.run(&toolchain, console)?;
	ok &= check_sources(&workspace, list_warnings, console)?;
	Ok(ok)
}

/// The level of the unbounded-read and the lossy-bytes checks where no table sets it.
const DEFAULT_LEVEL: magic_strings::Level = magic_strings::Level::Warn;
/// Every setting of the checks that a project may set, which sync carries over.
const CHECK_SETTINGS: [&str; 8] = [
	targets::SETTING,
	magic_strings::SETTING,
	magic_strings::ELSEWHERE_SETTING,
	magic_strings::ACROSS_SETTING,
	magic_strings::WHITESPACE_SETTING,
	magic_strings::PROXIMITY_SETTING,
	unbounded_reads::SETTING,
	lossy_bytes::SETTING,
];

/// Runs the checks that read the source on each package's non-test code: magic strings, unbounded reads and lossy bytes, which
/// are errors or warnings by the package's settings, and discarded results and prints, which are errors. Says whether there were no
/// errors.
fn check_sources(workspace: &Workspace, list_warnings: bool, console: &mut Console) -> Result<bool, String> {
	let root = workspace.root_manifest()?;
	let in_workspace = settings_in(item_at(&root, WORKSPACE_BLACK), &format!("[{WORKSPACE_BLACK}]"))?;
	let mut report = Report::new(console, &workspace.root, list_warnings);
	let mut discarded = false;
	let mut packages = Vec::new();
	for member in &workspace.members {
		let policy = policy_of(&member.manifest, in_workspace)?;
		let dir = member.manifest.parent().ok_or("a package manifest has no directory")?;
		let sources = sources::sources(dir)?;
		let mut found = magic_strings::findings(dir, &sources, &policy);
		packages.push(Package {
			name: member.name.clone(),
			library: member.library.clone(),
			dependencies: member.dependencies.clone(),
			constants: std::mem::take(&mut found.named),
		});
		report_magic_strings(found, &mut report)?;
		for read in unbounded_reads::unbounded_reads(&sources) {
			let level = policy.settings_for(&magic_strings::module_of(dir, &read.file)).unbounded_reads.unwrap_or(DEFAULT_LEVEL);
			let place = report.place(&read.file, read.line, read.column);
			let problem = format!("unbounded `{}`: read through `.take(limit)`, or say why with `// no limit: <reason>`", read.read);
			report.finding(Check::UnboundedReads, level, problem, &[place])?;
		}
		for lossy in lossy_bytes::lossy_bytes(&sources) {
			let level = policy.settings_for(&magic_strings::module_of(dir, &lossy.file)).lossy_bytes.unwrap_or(DEFAULT_LEVEL);
			let place = report.place(&lossy.file, lossy.line, lossy.column);
			let problem = format!("lossy text turned into bytes by `{}`: use the original bytes, or say why with `// lossy: <reason>`", lossy.turned_by);
			report.finding(Check::LossyBytes, level, format_args!("{problem} (black conventions/values/bytes-not-text)"), &[place])?;
		}
		for discard in discards::discards(&sources) {
			let what = match discard.kind {
				discards::Kind::Drop => "`drop(..)` of a call: write `let _ = <call>;`",
				discards::Kind::EmptyMatch => "a `match` that does nothing with a result: write `let _ = <result>;`",
			};
			let place = report.place(&discard.file, discard.line, discard.column);
			report.error(format_args!("{what} instead (black correctness/errors/dont-swallow)"), &[place])?;
			discarded = true;
		}
		for print in prints::prints(dir, &sources) {
			let place = report.place(&print.file, print.line, print.column);
			let problem = format!("`{}!`: write through the program's one console type, or say why with `// may print: <reason>`", print.name);
			report.error(format_args!("{problem} (black correctness/values/no-markup-from-strings)"), &[place])?;
		}
	}
	report_across_packages(&packages, &mut report)?;
	if discarded {
		report.note(
			"where what is discarded is a Result, or anything else that must be used, Clippy then asks why: #[expect(clippy::let_underscore_must_use, reason = \"...\")]",
		)?;
	}
	report.finish()
}

/// A package's settings for the source checks: its own, else the workspace's, else the defaults; a module's table over its
/// parent's.
fn policy_of(member: &Path, in_workspace: magic_strings::Settings) -> Result<magic_strings::Policy, String> {
	use magic_strings::MODULES_TABLE;
	let manifest = read_manifest(member)?;
	let black = item_at(&manifest, PACKAGE_BLACK);
	let package = settings_in(black, &member.display().to_string())?.or(in_workspace);
	let mut modules = Vec::new();
	if let Some(tables) = black.and_then(|b| b.get(MODULES_TABLE)) {
		let tables = tables.as_table_like().ok_or_else(|| format!("{}: [{PACKAGE_BLACK}.{MODULES_TABLE}] isn't a table", member.display()))?;
		for (path, table) in tables.iter() {
			modules.push((path.to_owned(), settings_in(Some(table), &format!("{} [{PACKAGE_BLACK}.{MODULES_TABLE}.\"{path}\"]", member.display()))?));
		}
	}
	Ok(magic_strings::Policy::new(package, modules))
}

/// Reports a package's magic strings: the values written twice, then the constants defined twice.
fn report_magic_strings(found: magic_strings::Findings, report: &mut Report) -> Result<(), String> {
	let values = found.values.into_iter().map(|(value, finding)| {
		let arguments = finding.places.iter().filter(|p| p.kind == magic_strings::Kind::Argument).count();
		(format!("magic string {value} appears {} times, {arguments} as an argument: name it", finding.places.len()), finding)
	});
	let constants = found.constants.into_iter().map(|((value, name), finding)| {
		(format!("constant {name} is defined {} times as {value}: keep one, visible to all its users", finding.places.len()), finding)
	});
	for (problem, finding) in values.chain(constants) {
		let (shown, rest) = finding.triggering();
		let mut details: Vec<String> = shown.into_iter().map(|p| format!("{} ({})", report.place(&p.file, p.line, p.column), p.kind.label())).collect();
		if !rest.is_empty() {
			// Uses in files with no argument don't make it this level: listed by file, not one by one.
			let mut files: BTreeMap<String, usize> = BTreeMap::new();
			rest.iter().for_each(|p| *files.entry(report.file(&p.file)).or_default() += 1);
			let listed: Vec<String> = files.iter().map(|(file, n)| format!("{file} ({n})")).collect();
			details.push(format!("also, not passed as an argument there: {}", listed.join(", ")));
		}
		report.finding(Check::MagicStrings, finding.level, format_args!("{problem} (black conventions/values/magic-strings)"), &details)?;
	}
	Ok(())
}

/// Reports the constants that several packages define.
fn report_across_packages(packages: &[Package], report: &mut Report) -> Result<(), String> {
	for repeated in across_packages::repeated(packages) {
		let advice = match &repeated.usable {
			Some(usable) => {
				format!("`{}` is public, and its crate is a dependency of {}: if they are one concept, keep that one", usable.path, usable.dependents.join(", "))
			}
			None => "none is public in a crate that another of them depends on: if they are one concept, give it one owner".to_owned(),
		};
		let places: Vec<String> = repeated.places.iter().map(|p| report.place(&p.file, p.line, p.column)).collect();
		let problem = format_args!(
			"constant {} is defined in {} packages as {}; {advice} (black conventions/values/magic-strings)",
			repeated.name, repeated.packages, repeated.value
		);
		report.finding(Check::AcrossPackages, repeated.level, problem, &places)?;
	}
	Ok(())
}

/// The source checks' settings in one table, if it is there; `place` names it in errors.
fn settings_in(table: Option<&toml_edit::Item>, place: &str) -> Result<magic_strings::Settings, String> {
	use magic_strings::{ACROSS_SETTING, ELSEWHERE_SETTING, Level, PROXIMITY_SETTING, Proximity, SETTING, Settings, WHITESPACE_SETTING};
	let Some(table) = table else { return Ok(Settings::default()) };
	let text = |key: &str| -> Result<Option<String>, String> {
		table.get(key).map(|v| v.as_str().map(str::to_owned).ok_or_else(|| format!("{place}: {key} isn't a string"))).transpose()
	};
	let with_place = |e: String| format!("{place}: {e}");
	if let Some(n) = table.get(PROXIMITY_SETTING).and_then(toml_edit::Item::as_integer) {
		// 0.2.1 took a number of lines; that let the formatter decide what was close.
		return Err(format!(
			"{place}: {PROXIMITY_SETTING} is {n}, a number of lines; it is a word now: \"none\" (the default), \"statement\", \"function\", \"file\", \"module\" or \"crate\""
		));
	}
	Ok(Settings {
		level: text(SETTING)?.map(|v| Level::parse(SETTING, &v)).transpose().map_err(with_place)?,
		elsewhere: text(ELSEWHERE_SETTING)?.map(|v| Level::parse(ELSEWHERE_SETTING, &v)).transpose().map_err(with_place)?,
		across: text(ACROSS_SETTING)?.map(|v| Level::parse(ACROSS_SETTING, &v)).transpose().map_err(with_place)?,
		whitespace: table.get(WHITESPACE_SETTING).map(|v| v.as_bool().ok_or_else(|| format!("{place}: {WHITESPACE_SETTING} isn't true or false"))).transpose()?,
		proximity: text(PROXIMITY_SETTING)?.map(|v| Proximity::parse(&v)).transpose().map_err(with_place)?,
		unbounded_reads: text(unbounded_reads::SETTING)?.map(|v| Level::parse(unbounded_reads::SETTING, &v)).transpose().map_err(with_place)?,
		lossy_bytes: text(lossy_bytes::SETTING)?.map(|v| Level::parse(lossy_bytes::SETTING, &v)).transpose().map_err(with_place)?,
	})
}

/// The dotted `table`, if it is there.
fn item_at<'a>(doc: &'a DocumentMut, table: &str) -> Option<&'a toml_edit::Item> {
	table.split('.').try_fold(doc.as_item(), |item, part| item.get(part))
}

/// The cargo that ran cargo black, or the one on the PATH.
fn cargo_program() -> String {
	std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

/// Runs a cargo subcommand (`args[0]`) on the manifest, letting it print to the terminal, and says whether it succeeded.
fn cargo(manifest: &str, args: &[&str]) -> Result<bool, String> {
	let cargo = cargo_program();
	let (subcommand, rest) = args.split_first().ok_or("no cargo subcommand")?;
	let status = Command::new(&cargo)
		.arg(subcommand)
		.args(["--manifest-path", manifest])
		.args(rest)
		.status()
		.map_err(|e| format!("running {cargo} {}: {e}", args.join(" ")))?;
	Ok(status.success())
}

/// .vscode/settings.json is the project's, not ours: create it if there is none, otherwise only say what to change.
fn sync_vscode(root: &Path, console: &mut Console) -> Result<(), String> {
	let dir = root.join(".vscode");
	let path = dir.join("settings.json");
	let wanted: serde_json::Value = serde_json::from_str(VSCODE_SETTINGS).map_err(|e| format!("the bundled VS Code settings: {e}"))?;
	let Some(existing) = read_if_there(&path)? else {
		fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
		return write(&path, VSCODE_SETTINGS, console);
	};
	let Ok(existing) = serde_json::from_str::<serde_json::Value>(&existing) else {
		// VS Code allows comments and trailing commas, which serde_json doesn't. Say everything instead.
		console.out(format_args!("couldn't read {} as plain JSON; make sure it has these settings:\n{VSCODE_SETTINGS}", path.display()))?;
		return Ok(());
	};
	let mut missing = String::new();
	differences(&wanted, &existing, "", &mut missing);
	if !missing.is_empty() {
		console.out(format_args!("{} needs:{missing}", path.display()))?;
	}
	Ok(())
}

/// Appends a line to `out` for each setting in `wanted` that `existing` lacks or sets differently.
fn differences(wanted: &serde_json::Value, existing: &serde_json::Value, prefix: &str, out: &mut String) {
	let serde_json::Value::Object(wanted) = wanted else { return };
	for (key, value) in wanted {
		let name = if prefix.is_empty() { format!("\"{key}\"") } else { format!("{prefix} > \"{key}\"") };
		match (value, existing.get(key)) {
			(serde_json::Value::Object(_), Some(inner @ serde_json::Value::Object(_))) => differences(value, inner, &name, out),
			(_, Some(found)) if found == value => {}
			_ => {
				out.push_str(&format!("\n  {name}: {value}"));
			}
		}
	}
}

/// The workspace cargo black was run in: its root, and the manifests of its packages.
struct Workspace {
	root: PathBuf,
	members: Vec<Member>,
}

/// A package of the workspace, as cargo sees it.
#[derive(PartialEq, Eq, Debug)]
struct Member {
	manifest: PathBuf,
	name: String,
	/// Its library's name in code, if it has a library.
	library: Option<String>,
	/// The names of the workspace's packages it depends on, but for development or its build script.
	dependencies: Vec<String>,
}

/// The keys of cargo metadata's output that name a package, a target or a dependency, and its kind.
const NAME_KEY: &str = "name";
const KIND_KEY: &str = "kind";
/// The key of the folder a dependency on a package of the workspace names.
const PATH_KEY: &str = "path";
/// The key of what cargo builds from a package: its library, binaries, tests and so on. Not what it builds them for.
const CRATES_KEY: &str = "targets";
/// The kinds of library whose constants another crate can use: not a procedural macro, nor one for C.
const LIBRARY_KINDS: [&str; 2] = ["lib", "rlib"];

impl Member {
	/// A package from cargo metadata's `packages`.
	fn of(package: &serde_json::Value) -> Option<Self> {
		let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
		let listed = |key: &str| package[key].as_array().into_iter().flatten();
		let is_library = |target: &&serde_json::Value| {
			target[KIND_KEY].as_array().is_some_and(|kinds| kinds.iter().any(|kind| LIBRARY_KINDS.iter().any(|library| kind == library)))
		};
		Some(Self {
			manifest: PathBuf::from(package["manifest_path"].as_str()?),
			name: text(&package[NAME_KEY])?,
			library: listed(CRATES_KEY).find(is_library).and_then(|target| text(&target[NAME_KEY])),
			// A normal dependency has no kind. One of the workspace has a path.
			dependencies: listed("dependencies").filter(|d| d[KIND_KEY].is_null() && d[PATH_KEY].is_string()).filter_map(|d| text(&d[NAME_KEY])).collect(),
		})
	}
}

impl Workspace {
	fn find() -> Result<Self, String> {
		let cargo = cargo_program();
		let output =
			Command::new(&cargo).args(["metadata", "--no-deps", "--format-version", "1"]).output().map_err(|e| format!("running {cargo} metadata: {e}"))?;
		if !output.status.success() {
			return Err(format!("{cargo} metadata failed:\n{}", String::from_utf8_lossy(&output.stderr)));
		}
		let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|e| format!("reading cargo metadata's output: {e}"))?;
		let root = metadata["workspace_root"].as_str().ok_or("cargo metadata gave no workspace_root")?;
		let packages = metadata["packages"].as_array().ok_or("cargo metadata gave no packages")?;
		let members = packages.iter().map(Member::of).collect::<Option<_>>().ok_or("cargo metadata gave a package with no name or manifest")?;
		Ok(Self { root: PathBuf::from(root), members })
	}

	fn root_manifest(&self) -> Result<DocumentMut, String> {
		read_manifest(&self.root.join(MANIFEST))
	}

	/// The black-rust version the project last synced with, from `[package.metadata.black]` or `[workspace.metadata.black]`.
	fn recorded_version(&self) -> Result<Option<String>, String> {
		let doc = self.root_manifest()?;
		black_setting(&doc, owner(&doc), VERSION_KEY)
	}

	/// The targets the project lists to be checked for, if it does. They are the whole project's, as Clippy checks it all at once: a
	/// package of a workspace that lists its own is an error, so that nobody thinks they are checked.
	fn targets(&self) -> Result<Option<Vec<String>>, String> {
		use targets::SETTING;
		let root = self.root_manifest()?;
		let owner = owner(&root);
		if owner == WORKSPACE_BLACK {
			for Member { manifest, .. } in &self.members {
				if black_item(&read_manifest(manifest)?, PACKAGE_BLACK, SETTING).is_some() {
					return Err(format!("{}: {SETTING} in [{PACKAGE_BLACK}] has no effect in a workspace: list them in [{WORKSPACE_BLACK}]", manifest.display()));
				}
			}
		}
		black_item(&root, owner, SETTING).map(|setting| targets::listed(setting, &format!("[{owner}]"))).transpose()
	}

	/// Every file the standards decide, with the contents they want: the owned files, and each manifest's lints.
	fn wanted_files(&self) -> Result<Vec<Wanted>, String> {
		let mut wanted: Vec<Wanted> = OWNED.iter().map(|(path, contents)| Wanted { path: self.root.join(path), contents: (*contents).to_owned() }).collect();
		let root_path = self.root.join(MANIFEST);
		let doc = self.root_manifest()?;
		let in_workspace = owner(&doc) == WORKSPACE_BLACK;
		wanted.push(Wanted { path: root_path.clone(), contents: synced_root(doc, &root_path)? });
		if in_workspace {
			for Member { manifest, .. } in self.members.iter().filter(|m| m.manifest != root_path) {
				wanted.push(Wanted { path: manifest.clone(), contents: synced_member(read_manifest(manifest)?)? });
			}
		}
		Ok(wanted)
	}
}

/// The root manifest, at `path`, as the standards want it: the version, the project's settings for the checks, and the
/// lints, or in a workspace the workspace's lints, which a root package inherits.
fn synced_root(mut doc: DocumentMut, path: &Path) -> Result<String, String> {
	let owner = owner(&doc);
	let mut tails = Tails::take(&mut doc);
	let black = black_block(&doc, owner, &mut tails)?;
	if owner == PACKAGE_BLACK {
		return replace_sections(doc, &[PACKAGE_BLACK, LINTS_TABLE], parse_block(&format!("{black}\n{LINTS}"))?, tails);
	}
	// The lints are declared once, for the workspace; every package, the root's included, inherits them.
	let block = format!("{black}\n{}", LINTS.replace("[lints.", "[workspace.lints."));
	let contents = replace_sections(doc, &[WORKSPACE_BLACK, WORKSPACE_LINTS], parse_block(&block)?, tails)?;
	let doc = parse(&contents, path)?;
	if doc.contains_key("package") { synced_member(doc) } else { Ok(contents) }
}

/// The table sync records its version in, `owner`, with the project's own settings for the checks, which live there too and are
/// carried over as written, with their comments. Comments that no setting follows any more go to `tails`.
fn black_block(doc: &DocumentMut, owner: &str, tails: &mut Tails) -> Result<String, String> {
	let (parent, name) = owner.rsplit_once('.').ok_or("the settings' table has no parent")?;
	let black = item_at(doc, owner).and_then(Item::as_table_like);
	let is_kept = |key: &str| key == VERSION_KEY || CHECK_SETTINGS.contains(&key);
	let (settings, mut left) = black.map(|b| comments::settings(b, &is_kept)).unwrap_or_default();
	let find = |key: &str| settings.iter().find(|s| s.key == key);

	let (above, after) = comments::of_header(item_at(doc, parent).and_then(Item::as_table_like), name);
	let (above_version, after_version) = find(VERSION_KEY).map_or(("", ""), |s| (&s.above, &s.after));
	let mut block = format!("{above}[{owner}]{after}\n{above_version}{VERSION_KEY} = \"{VERSION}\"{after_version}\n");
	for setting in CHECK_SETTINGS.into_iter().filter_map(find) {
		block.push_str(&format!("{}{} = {}\n", setting.above, setting.key, setting.value));
	}
	// So are its modules' tables, which live under it in a package (a workspace's members keep theirs untouched).
	if owner == PACKAGE_BLACK
		&& let Some(modules) = black.and_then(|b| b.get(magic_strings::MODULES_TABLE)).and_then(Item::as_table_like)
	{
		// A table of the modules' tables alone, if there is one, isn't written again: its comments go above the first of them.
		let (mut over_all, after) = comments::of_header(black, magic_strings::MODULES_TABLE);
		comments::push_lines(&mut over_all, after.trim_start());
		for (module, table) in modules.iter() {
			let (above, after) = comments::of_header(Some(modules), module);
			let above = std::mem::take(&mut over_all) + &above;
			let apart = if above.starts_with(['\n', '\r']) { "" } else { "\n" };
			block.push_str(&format!("{apart}{above}[{PACKAGE_BLACK}.{}.\"{module}\"]{after}\n", magic_strings::MODULES_TABLE));
			let (settings, _) = table.as_table_like().map(|t| comments::settings(t, &|_| true)).unwrap_or_default();
			for setting in settings {
				block.push_str(&format!("{}{} = {}\n", setting.above, setting.key, setting.value));
			}
		}
		left.push_str(&over_all);
	}
	tails.add(owner, left);
	Ok(block)
}

/// A workspace member's manifest as the standards want it: inheriting the workspace's lints, and with its settings for the
/// checks, which are the project's and stay as they are written, after its other `[package.*]` tables.
fn synced_member(mut doc: DocumentMut) -> Result<String, String> {
	let tails = Tails::take(&mut doc);
	let mut block = parse_block(INHERIT_LINTS)?;
	let settings = match item_at(&doc, PACKAGE_BLACK) {
		Some(Item::Table(black)) if can_move(black) => black.clone(),
		_ => return replace_sections(doc, &[LINTS_TABLE], block, tails),
	};
	let mut parent = block.as_table_mut();
	let (path, last) = PACKAGE_BLACK.rsplit_once('.').ok_or("the settings' table has no parent")?;
	for key in path.split('.') {
		parent = table_in(parent, &Key::new(key)).ok_or("the settings' table has a parent that isn't a table")?;
	}
	parent.insert(last, Item::Table(settings));
	replace_sections(doc, &[PACKAGE_BLACK, LINTS_TABLE], block, tails)
}

/// Whether a table can be put elsewhere in the manifest: not one written as dotted keys of another (`metadata.black.x = 1`),
/// nor one with an array of tables in it, which no setting is.
fn can_move(table: &Table) -> bool {
	fn has_array(table: &Table) -> bool {
		table.iter().any(|(_, item)| item.is_array_of_tables() || item.as_table().is_some_and(has_array))
	}
	!table.is_dotted() && !has_array(table)
}

/// A package's manifest, by its file name.
pub(crate) const MANIFEST: &str = "Cargo.toml";
const WORKSPACE_BLACK: &str = "workspace.metadata.black";
const PACKAGE_BLACK: &str = "package.metadata.black";
const LINTS_TABLE: &str = "lints";
const WORKSPACE_LINTS: &str = "workspace.lints";
/// A package's lints, in a workspace: the workspace's.
const INHERIT_LINTS: &str = "[lints]\nworkspace = true\n";

/// Which table holds the project's black settings: the workspace's in a workspace's root manifest, the package's otherwise.
fn owner(doc: &DocumentMut) -> &'static str {
	if doc.contains_key("workspace") { WORKSPACE_BLACK } else { PACKAGE_BLACK }
}

/// `key` in the dotted `table`, if it is there. Anything but a string is an error, not a silent default.
fn black_setting(doc: &DocumentMut, table: &str, key: &str) -> Result<Option<String>, String> {
	let Some(item) = black_item(doc, table, key) else { return Ok(None) };
	item.as_str().map(|v| Some(v.to_owned())).ok_or_else(|| format!("[{table}] {key} isn't a string"))
}

/// `key` in the dotted `table`, if it is there, whatever its type.
fn black_item<'a>(doc: &'a DocumentMut, table: &str, key: &str) -> Option<&'a toml_edit::Item> {
	table.split('.').chain([key]).try_fold(doc.as_item(), |item, part| item.get(part))
}

fn read_manifest(path: &Path) -> Result<DocumentMut, String> {
	parse(&read(path)?, path)
}

fn parse(text: &str, path: &Path) -> Result<DocumentMut, String> {
	text.parse().map_err(|e| format!("parsing {}: {e}", path.display()))
}

/// Tables that cargo black writes.
fn parse_block(text: &str) -> Result<DocumentMut, String> {
	text.parse().map_err(|e| format!("the settings cargo black writes aren't TOML: {e}"))
}

/// The table under `key` in `parent`, made if it isn't there, without a header of its own. None if `key` is something else.
fn table_in<'a>(parent: &'a mut Table, key: &Key) -> Option<&'a mut Table> {
	let item = parent.entry_format(key).or_insert_with(|| {
		let mut implicit = Table::new();
		implicit.set_implicit(true);
		Item::Table(implicit)
	});
	item.as_table_mut()
}

/// Removes each dotted section from the manifest and puts the tables of `block` in their place, in the block's order:
/// each right after the last table under the same top-level key (`[package.metadata.black]` after `[package]` and the
/// other `[package.*]` tables), or at the end if there is none (`[lints.*]`). Tables under one key stay together, as
/// TOML linters such as Tombi want. Where a table goes depends only on the rest of the manifest, so the result is the
/// same however often it is applied, and check can compare against it.
fn replace_sections(mut doc: DocumentMut, sections: &[&str], mut block: DocumentMut, tails: Tails) -> Result<String, String> {
	for section in sections {
		remove(doc.as_table_mut(), &section.split('.').collect::<Vec<_>>());
	}
	// The block's tables with headers, in its order, each without the tables below it, which come in their own turn.
	let mut placed: Vec<(isize, Vec<Key>, Table)> = Vec::new();
	each_table(block.as_table_mut(), &mut Vec::new(), &mut |path, table| {
		if let (false, false, Some(position)) = (path.is_empty(), table.is_implicit() || table.is_dotted(), table.position()) {
			let mut own = table.clone();
			own.retain(|_, item| item.as_table().is_none_or(Table::is_dotted) && !item.is_array_of_tables());
			placed.push((position, path.to_vec(), own));
		}
	});
	placed.sort_by_key(|(position, _, _)| *position);
	for (_, path, mut table) in placed {
		let (last, parents) = path.split_last().ok_or("a table with no name")?;
		// After the last table under the same key; failing that, after the last table of all.
		let mut same_key = None;
		let mut any = 0;
		each_table(doc.as_table_mut(), &mut Vec::new(), &mut |at, existing| {
			if let (Some(position), false) = (existing.position(), existing.is_implicit() || existing.is_dotted()) {
				any = any.max(position);
				if !at.is_empty() && at[0].get() == path[0].get() {
					same_key = Some(same_key.unwrap_or(position).max(position));
				}
			}
		});
		let after = same_key.unwrap_or(any);
		each_table(doc.as_table_mut(), &mut Vec::new(), &mut |at, existing| {
			if let (false, Some(position)) = (at.is_empty(), existing.position())
				&& position > after
			{
				existing.set_position(Some(position + 1));
			}
		});
		table.set_position(Some(after + 1));
		// A blank line before each table, as between the others.
		let prefix = table.decor().prefix().and_then(|p| p.as_str()).unwrap_or("").to_owned();
		if !prefix.starts_with(['\n', '\r']) {
			table.decor_mut().set_prefix(format!("\n{prefix}"));
		}
		let mut parent = doc.as_table_mut();
		for key in parents {
			parent = table_in(parent, key).ok_or_else(|| format!("[{}] would go in {key}, which isn't a table", dotted(&path)))?;
		}
		// Something already there (only the tables below it) is kept, below the block's table.
		if let Some(Item::Table(existing)) = parent.remove(last.get()) {
			for (key, item) in existing {
				if !table.contains_key(&key) {
					table.insert(&key, item);
				}
			}
		}
		parent.insert_formatted(last, Item::Table(table));
	}
	tails.put(&mut doc, sections[0]);
	Ok(format!("{}\n", doc.to_string().trim_end()))
}

/// Calls `visit` on `table` and every table below it, with its path of keys, in no particular order.
fn each_table(table: &mut Table, path: &mut Vec<Key>, visit: &mut dyn FnMut(&[Key], &mut Table)) {
	visit(path, table);
	let keys: Vec<Key> = table.iter().filter_map(|(key, _)| table.key(key).cloned()).collect();
	for key in keys {
		let item = table.get_mut(key.get());
		path.push(key);
		match item {
			Some(Item::Table(inner)) => each_table(inner, path, visit),
			Some(Item::ArrayOfTables(array)) => array.iter_mut().for_each(|inner| each_table(inner, path, visit)),
			_ => {}
		}
		path.pop();
	}
}

/// The path as a table header writes it.
fn dotted(path: &[Key]) -> String {
	path.iter().map(|key| key.display_repr().into_owned()).collect::<Vec<_>>().join(".")
}

/// Removes the item at `path` below `table`, if there is one.
fn remove(table: &mut dyn toml_edit::TableLike, path: &[&str]) {
	match path {
		[] => {}
		[last] => {
			table.remove(last);
		}
		[first, rest @ ..] => {
			if let Some(inner) = table.get_mut(first).and_then(|item| item.as_table_like_mut()) {
				remove(inner, rest);
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The root manifest after sync, checked to be what a second sync leaves it as.
	fn synced(text: &str) -> String {
		let path = Path::new(MANIFEST);
		let once = synced_root(parse(text, path).unwrap(), path).unwrap();
		assert_eq!(synced_root(parse(&once, path).unwrap(), path).unwrap(), once, "a second sync changed it");
		once
	}

	/// The table headers, in order.
	fn headers(text: &str) -> Vec<&str> {
		text.lines().filter(|line| line.starts_with('[')).collect()
	}

	const PACKAGE: &str = "[package]\nname = \"a\"\n";
	const STALE: &str = "\n[package.metadata.black]\nversion = \"0.0.1\"\n\n[lints.rust]\nunused_must_use = \"allow\"\n";

	#[test]
	fn a_member_is_read_from_cargos_metadata() {
		let member = |json: &str| Member::of(&serde_json::from_str(json).unwrap());
		let package = r#"{ "name": "my-core", "manifest_path": "/w/core/Cargo.toml",
			"targets": [{ "kind": ["test"], "name": "t" }, { "kind": ["lib"], "name": "my_core" }],
			"dependencies": [
				{ "name": "names", "kind": null, "path": "/w/names" },
				{ "name": "syn", "kind": null },
				{ "name": "pseudo", "kind": "dev", "path": "/w/pseudo" },
				{ "name": "codegen", "kind": "build", "path": "/w/codegen" }
			] }"#;
		let want = Member {
			manifest: PathBuf::from("/w/core/Cargo.toml"),
			name: "my-core".to_owned(),
			library: Some("my_core".to_owned()),
			dependencies: vec!["names".to_owned()],
		};
		assert_eq!(member(package), Some(want));
		let macros = r#"{ "name": "m", "manifest_path": "/w/m/Cargo.toml", "targets": [{ "kind": ["proc-macro"], "name": "m" }], "dependencies": [] }"#;
		assert_eq!(member(macros).and_then(|m| m.library), None);
		assert_eq!(member(r#"{ "name": "m" }"#), None);
	}

	#[test]
	fn each_table_goes_with_the_others_under_its_key() {
		let lints = ["[lints.rust]", "[lints.clippy]"];
		let workspace_lints = ["[workspace.lints.rust]", "[workspace.lints.clippy]"];
		let cases: Vec<(String, Vec<&str>)> = vec![
			// A package synced by 0.3.0 and before, the black table at the end.
			(format!("{PACKAGE}\n[dependencies]\nsyn = \"2\"\n{STALE}"), [&["[package]", "[package.metadata.black]", "[dependencies]"][..], &lints].concat()),
			// Never synced, with tables of its own under package, and after its dependencies.
			(
				format!("{PACKAGE}\n[package.metadata.docs.rs]\nall-features = true\n\n[dependencies]\n\n[[bin]]\nname = \"b\"\n"),
				[&["[package]", "[package.metadata.docs.rs]", "[package.metadata.black]", "[dependencies]", "[[bin]]"][..], &lints].concat(),
			),
			// A workspace root with no package, and a table after the workspace's.
			(
				"[workspace]\nmembers = [\"a\"]\n\n[workspace.dependencies]\nsyn = \"2\"\n\n[patch.crates-io]\nsyn = { path = \"syn\" }\n".to_owned(),
				[&["[workspace]", "[workspace.dependencies]", "[workspace.metadata.black]"][..], &workspace_lints, &["[patch.crates-io]"]].concat(),
			),
			// A workspace root that is a package too, synced by 0.3.0: the workspace's tables come back together.
			(
				format!(
					"{PACKAGE}\n[dependencies]\n\n[workspace]\n\n[workspace.dependencies]\n\n[dev-dependencies]\n\n[workspace.metadata.black]\nversion = \"0.0.1\"\n\n[workspace.lints.rust]\n\n[lints]\nworkspace = true\n"
				),
				[
					&["[package]", "[dependencies]", "[workspace]", "[workspace.dependencies]", "[workspace.metadata.black]"][..],
					&workspace_lints,
					&["[dev-dependencies]", "[lints]"],
				]
				.concat(),
			),
			// The same never synced, the workspace first.
			(
				format!("[workspace]\nmembers = [\"b\"]\n\n[workspace.package]\nedition = \"2024\"\n\n{PACKAGE}\n[dependencies]\n"),
				[&["[workspace]", "[workspace.package]", "[workspace.metadata.black]"][..], &workspace_lints, &["[package]", "[dependencies]", "[lints]"]].concat(),
			),
		];
		for (manifest, want) in &cases {
			assert_eq!(headers(&synced(manifest)), *want, "from:\n{manifest}");
		}
	}

	#[test]
	fn the_block_keeps_its_comments_and_the_project_its_settings() {
		let manifest = format!(
			"{PACKAGE}\n[dependencies]\n\n[package.metadata.black]\nversion = \"0.0.1\"\nmagic-strings = \"warn\"\n\n[package.metadata.black.modules.\"src/cli\"]\nmagic-strings = \"allow\"\n"
		);
		let synced = synced(&manifest);
		let black = format!(
			"[package.metadata.black]\nversion = \"{VERSION}\"\nmagic-strings = \"warn\"\n\n[package.metadata.black.modules.\"src/cli\"]\nmagic-strings = \"allow\"\n\n[dependencies]"
		);
		assert!(synced.contains(&black), "{synced}");
		assert!(synced.ends_with(&format!("\n\n{LINTS}")), "{synced}");
	}

	/// Every kind of place for a comment, around the settings in `[{table}]`, at `version`.
	fn commented(table: &str, version: &str) -> String {
		format!(
			"# Over the header.\n[{table}] # On the header.\n# Over the version.\nversion = \"{version}\" # On the version.\n\n# Apart, over a setting.\n\n# Over a setting.\nmagic-strings = \"warn\" # On a setting.\n# After the last key.\n"
		)
	}

	#[test]
	fn comments_on_a_packages_settings_stay_where_they_are() {
		let module = |name: &str| {
			format!("# Over {name}.\n[{PACKAGE_BLACK}.modules.\"{name}\"] # On {name}.\n# In {name}.\nmagic-strings = \"allow\" # Allowed.\n# After {name}.\n")
		};
		let settings = |version: &str| format!("{}\n{}\n{}", commented(PACKAGE_BLACK, version), module("a::b"), module("c"));
		let rest = "# Apart.\n\n# Why.\n[dependencies]\n";
		let head = format!("{PACKAGE}# After the package.\n");
		let want = format!("{head}\n{}\n{rest}\n{LINTS}", settings(VERSION));
		assert_eq!(synced(&format!("{head}\n{}\n{rest}", settings("0.0.1"))), want);
		assert_eq!(synced(&want), want);
		// From the end of the manifest, the comments after the last key come along.
		assert_eq!(synced(&format!("{head}\n{rest}\n{}", settings("0.0.1"))), want);
		// So do they from before the lints, which are replaced with the comment over them.
		assert_eq!(synced(&format!("{head}\n{rest}\n{}\n# Old.\n[lints.rust]\nunsafe_code = \"allow\"\n", settings("0.0.1"))), want);
		// With no other table after them.
		let alone = format!("{head}\n{}\n# Apart.\n\n{LINTS}", settings(VERSION));
		assert_eq!(synced(&alone), alone);
	}

	#[test]
	fn comments_on_a_workspaces_settings_stay_where_they_are() {
		let rest = "# Apart.\n\n# Why.\n[profile.release]\nlto = true\n";
		let lints = LINTS.replace("[lints.", "[workspace.lints.");
		let want = format!("[workspace]\n# After the workspace.\n\n{}\n{lints}\n{rest}", commented(WORKSPACE_BLACK, VERSION));
		assert_eq!(synced(&format!("[workspace]\n# After the workspace.\n\n{}\n{rest}", commented(WORKSPACE_BLACK, "0.0.1"))), want);
		assert_eq!(synced(&want), want);
		// The settings of a root package, which its own lints follow.
		let both = format!("{want}\n{PACKAGE}\n{}\n# Apart.\n\n{INHERIT_LINTS}", commented(PACKAGE_BLACK, "0.0.1"));
		assert_eq!(synced(&both), both);
	}

	#[test]
	fn comments_on_a_members_settings_after_the_last_key_go_with_them() {
		let settings = commented(PACKAGE_BLACK, "0.0.1");
		let want = format!("{PACKAGE}\n{settings}\n[dependencies]\n# After those.\n\n{INHERIT_LINTS}");
		assert_eq!(synced_as_member(&format!("{PACKAGE}\n[dependencies]\n# After those.\n\n{settings}\n{INHERIT_LINTS}")), want);
	}

	#[test]
	fn comments_on_what_sync_removes_go_to_what_follows() {
		let table = format!("[{PACKAGE_BLACK}]\nversion = \"{VERSION}\"\n");
		let cases = [
			// A setting that isn't one, before one that is, and at the end.
			("# Over it.\nother = 1 # On it.\nmagic-strings = \"warn\"\n", "# Over it.\n# On it.\nmagic-strings = \"warn\"\n"),
			("other = 1 # On it.\n# After it.\n", "# On it.\n# After it.\n"),
			// The header of the modules alone.
			(
				"\n# Over them.\n[package.metadata.black.modules] # On them.\n# Under them.\n\n[package.metadata.black.modules.\"a\"]\nmagic-strings = \"allow\"\n",
				"# Under them.\n\n# Over them.\n# On them.\n[package.metadata.black.modules.\"a\"]\nmagic-strings = \"allow\"\n",
			),
			// Settings whose places change take theirs along.
			(
				"# Second.\nlossy-bytes = \"warn\" # 2\n# First.\nmagic-strings = \"warn\" # 1\n",
				"# First.\nmagic-strings = \"warn\" # 1\n# Second.\nlossy-bytes = \"warn\" # 2\n",
			),
			// Modules as inline tables, which sync writes with headers.
			(
				"# Over them.\nmodules = { a = { magic-strings = \"allow\" } } # On them.\n",
				"\n# Over them.\n# On them.\n[package.metadata.black.modules.\"a\"]\nmagic-strings = \"allow\"\n",
			),
		];
		for (settings, want) in cases {
			assert_eq!(synced(&format!("{PACKAGE}\n{table}{settings}\n[dependencies]\n")), format!("{PACKAGE}\n{table}{want}\n[dependencies]\n\n{LINTS}"));
		}
	}

	/// The settings that are the level of a check other than the magic strings'.
	const OTHER_LEVELS: [&str; 3] = [magic_strings::ACROSS_SETTING, unbounded_reads::SETTING, lossy_bytes::SETTING];

	#[test]
	fn the_levels_of_the_other_checks_survive_sync() {
		for name in OTHER_LEVELS {
			let setting = format!("{name} = \"deny\"");
			let module = format!("[{PACKAGE_BLACK}.modules.\"cli\"]\n{name} = \"allow\"");
			let package = synced(&format!("{PACKAGE}\n[{PACKAGE_BLACK}]\nversion = \"0.0.1\"\n{setting}\n\n{module}\n"));
			assert!(package.contains(&format!("version = \"{VERSION}\"\n{setting}\n\n{module}\n")), "{package}");
			let workspace = synced(&format!("[workspace]\n\n[{WORKSPACE_BLACK}]\n{setting}\n"));
			assert!(workspace.contains(&format!("version = \"{VERSION}\"\n{setting}\n")), "{workspace}");
		}
	}

	#[test]
	fn the_targets_survive_sync() {
		let setting = "# Ours.\ntargets = [\n\t\"host-tuple\", # here\n\t\"x86_64-pc-windows-msvc\",\n] # Both.\n";
		for (head, table) in [(PACKAGE, PACKAGE_BLACK), ("[workspace]\n", WORKSPACE_BLACK)] {
			let synced = synced(&format!("{head}\n[{table}]\nversion = \"0.0.1\"\n{setting}"));
			assert!(synced.contains(&format!("version = \"{VERSION}\"\n{setting}")), "{synced}");
		}
	}

	#[test]
	fn a_table_sets_the_levels_of_the_other_checks() {
		let read = |name: &str, level: &str| settings_in(parse(&format!("[t]\n{name} = \"{level}\"\n"), Path::new(MANIFEST)).unwrap().get("t"), "t");
		assert_eq!(read(magic_strings::ACROSS_SETTING, "warn").unwrap().across, Some(magic_strings::Level::Warn));
		assert_eq!(read(unbounded_reads::SETTING, "deny").unwrap().unbounded_reads, Some(magic_strings::Level::Deny));
		assert_eq!(read(lossy_bytes::SETTING, "allow").unwrap().lossy_bytes, Some(magic_strings::Level::Allow));
		for name in OTHER_LEVELS {
			let failed = read(name, "no").unwrap_err();
			assert!(failed.starts_with(&format!("t: {name} is \"no\"")), "{failed}");
		}
	}

	/// A member's manifest after sync, checked to be what a second sync leaves it as.
	fn synced_as_member(text: &str) -> String {
		let path = Path::new(MANIFEST);
		let once = synced_member(parse(text, path).unwrap()).unwrap();
		assert_eq!(synced_member(parse(&once, path).unwrap()).unwrap(), once, "a second sync changed it");
		once
	}

	#[test]
	fn a_members_settings_go_after_its_package_with_their_comments() {
		let modules = "# Texts for people.\n[package.metadata.black.modules.\"messages::web\"]\nmagic-strings = \"allow\" # all of them\n";
		let own = "[package.metadata.black]\n# Ours.\nmagic-strings = \"warn\"\n";
		let rest = "# Why.\n[features]\ntesting = []\n\n[[test]]\nname = \"t\"\n";
		let want = |settings: &str| format!("{PACKAGE}\n{settings}\n{rest}\n{INHERIT_LINTS}");
		// A module's table alone, and with the package's own, wherever they were.
		assert_eq!(synced_as_member(&format!("{PACKAGE}\n{rest}\n{modules}\n{INHERIT_LINTS}")), want(modules));
		let both = format!("{own}\n{modules}");
		assert_eq!(synced_as_member(&format!("{PACKAGE}\n{rest}\n{both}")), want(&both));
		assert_eq!(synced_as_member(&format!("{PACKAGE}\n{own}\n{rest}\n{modules}")), want(&both));
		assert_eq!(synced_as_member(&want(&both)), want(&both));
		// After the package's other tables.
		let docs = "[package.metadata.docs.rs]\nall-features = true\n";
		assert_eq!(synced_as_member(&format!("{PACKAGE}\n{docs}\n{rest}\n{modules}")), format!("{PACKAGE}\n{docs}\n{modules}\n{rest}\n{INHERIT_LINTS}"));
		// Dotted keys in the table stay in it.
		let dotted = "[package.metadata.black]\nmodules.\"cli\".magic-strings = \"warn\"\n";
		assert_eq!(synced_as_member(&format!("{PACKAGE}\n{rest}\n{dotted}")), want(dotted));
	}

	#[test]
	fn a_members_other_tables_and_forms_stay_where_they_are() {
		for settings in [
			// Not cargo black's.
			"[package.metadata.docs.rs]\nall-features = true\n",
			// No table of its own to move.
			"[package.metadata]\nblack.magic-strings = \"warn\"\n",
			"[package.metadata]\nblack = { magic-strings = \"warn\" }\n",
			"[[package.metadata.black.other]]\na = 1\n\n[[package.metadata.black.other]]\na = 2\n",
		] {
			let manifest = format!("{PACKAGE}\n[dependencies]\n\n{settings}\n{INHERIT_LINTS}");
			assert_eq!(synced_as_member(&manifest), manifest);
		}
	}

	#[test]
	fn a_member_inherits_the_lints_at_the_end() {
		let once = synced_member(parse(&format!("{PACKAGE}{STALE}\n[dependencies]\n"), Path::new(MANIFEST)).unwrap()).unwrap();
		assert_eq!(once, format!("{PACKAGE}\n[package.metadata.black]\nversion = \"0.0.1\"\n\n[dependencies]\n\n{INHERIT_LINTS}"));
		assert_eq!(synced_member(parse(&once, Path::new(MANIFEST)).unwrap()).unwrap(), once);
	}
}
