//! The targets Clippy checks a project for: those its settings list, one after another, or cargo's default without a list.
//!
//! rustc and Clippy see only the code that builds for the target they run for, so what is under `#[cfg(windows)]` is never
//! checked on Linux unless the project lists a Windows target.

use std::path::Path;
use std::process::Command;

use toml_edit::Item;

use crate::console::Console;

/// The setting that lists them.
pub const SETTING: &str = "targets";
/// The machine cargo black runs on, whichever it is: cargo's own name for it.
const HOST: &str = "host-tuple";
const TARGET_FLAG: &str = "--target";

/// What cargo black asks of cargo and rustc about targets.
pub trait Toolchain {
	/// The target that is this machine.
	fn host(&self) -> Result<String, String>;
	/// Whether the target's standard library is installed. A target rustc doesn't know is an error.
	fn has_std(&self, target: &str) -> Result<bool, String>;
	/// Runs Clippy for the target, or for cargo's default, and says whether it found nothing.
	fn clippy(&self, target: Option<&str>) -> Result<bool, String>;
}

/// The cargo and rustc that cargo black runs with, on a workspace's root manifest.
pub struct Installed<'a> {
	pub manifest: &'a str,
}

impl Toolchain for Installed<'_> {
	fn host(&self) -> Result<String, String> {
		rustc_print(&[HOST])
	}

	fn has_std(&self, target: &str) -> Result<bool, String> {
		let dir = rustc_print(&["target-libdir", TARGET_FLAG, target])?;
		Path::new(&dir).try_exists().map_err(|e| format!("looking for {dir}: {e}"))
	}

	fn clippy(&self, target: Option<&str>) -> Result<bool, String> {
		let mut args = vec!["clippy", "--workspace", "--all-targets"];
		args.extend(target.iter().flat_map(|target| [TARGET_FLAG, target]));
		args.extend(["--", "-D", "warnings"]);
		crate::cargo(self.manifest, &args)
	}
}

/// What `rustc --print <args>` prints, by the rustc that cargo would use.
fn rustc_print(args: &[&str]) -> Result<String, String> {
	let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
	let running = format!("{rustc} --print {}", args.join(" "));
	let output = Command::new(&rustc).arg("--print").args(args).output().map_err(|e| format!("running {running}: {e}"))?;
	if !output.status.success() {
		return Err(format!("{running} failed:\n{}", String::from_utf8_lossy(&output.stderr).trim_end()));
	}
	let printed = String::from_utf8(output.stdout).map_err(|e| format!("reading what {running} printed: {e}"))?;
	Ok(printed.trim_end().to_owned())
}

/// The targets the setting lists, as they are written. `place` names its table in errors.
pub fn listed(setting: &Item, place: &str) -> Result<Vec<String>, String> {
	let wrong = || format!("{place}: {SETTING} isn't a list of targets, such as [\"{HOST}\", \"x86_64-pc-windows-msvc\"]");
	let targets: Vec<String> = setting.as_array().ok_or_else(wrong)?.iter().map(|v| v.as_str().map(str::to_owned)).collect::<Option<_>>().ok_or_else(wrong)?;
	if targets.is_empty() {
		return Err(format!("{place}: {SETTING} is empty, so Clippy would check nothing: name a target, or remove the setting"));
	}
	Ok(targets)
}

/// A target to check, by the name rustc has for it.
struct Target {
	name: String,
	has_std: bool,
}

/// What Clippy is to be run for.
pub struct Plan(Option<Vec<Target>>);

impl Plan {
	/// Looks up what the setting lists, if it is there, each target once. One that rustc doesn't know is an error now, before
	/// anything has run.
	pub fn of(listed: Option<Vec<String>>, toolchain: &dyn Toolchain) -> Result<Self, String> {
		let Some(listed) = listed else { return Ok(Self(None)) };
		let mut targets: Vec<Target> = Vec::new();
		for name in listed {
			let name = if name == HOST { toolchain.host()? } else { name };
			if targets.iter().all(|t| t.name != name) {
				let has_std = toolchain.has_std(&name).map_err(|e| format!("{SETTING} lists \"{name}\": {e}"))?;
				targets.push(Target { name, has_std });
			}
		}
		Ok(Self(Some(targets)))
	}

	/// Runs Clippy for each target, saying which before its findings and which failed after the last, and returns whether none
	/// did. A target with no standard library fails, and the others are still checked.
	pub fn run(&self, toolchain: &dyn Toolchain, console: &mut Console) -> Result<bool, String> {
		let Some(targets) = &self.0 else { return toolchain.clippy(None) };
		let mut failed = Vec::new();
		for Target { name, has_std } in targets {
			if *has_std {
				console.error(format_args!("clippy for {name}:"))?;
			}
			if !has_std || !toolchain.clippy(Some(name))? {
				failed.push(name.as_str());
			}
		}
		for Target { name, .. } in targets.iter().filter(|t| !t.has_std) {
			console.error(format_args!("error: {name} wasn't checked: its standard library isn't installed; install it with `rustup target add {name}`"))?;
		}
		if !failed.is_empty() {
			console.error(format_args!("clippy failed for {}", failed.join(", ")))?;
		}
		Ok(failed.is_empty())
	}
}

#[cfg(test)]
mod tests {
	use std::cell::RefCell;

	use super::*;

	/// A machine that is `linux`, with these other targets, each with whether its library is installed and whether Clippy passes.
	struct PseudoToolchain {
		targets: Vec<(&'static str, bool, bool)>,
		/// What Clippy was run for, in order.
		checked: RefCell<Vec<Option<String>>>,
	}

	impl PseudoToolchain {
		fn new(targets: &[(&'static str, bool, bool)]) -> Self {
			Self { targets: targets.to_vec(), checked: RefCell::new(Vec::new()) }
		}

		fn target(&self, name: &str) -> Option<&(&'static str, bool, bool)> {
			self.targets.iter().find(|(known, _, _)| *known == name)
		}
	}

	impl Toolchain for PseudoToolchain {
		fn host(&self) -> Result<String, String> {
			Ok("linux".to_owned())
		}

		fn has_std(&self, target: &str) -> Result<bool, String> {
			self.target(target).map(|(_, has_std, _)| *has_std).ok_or_else(|| "no such target".to_owned())
		}

		fn clippy(&self, target: Option<&str>) -> Result<bool, String> {
			self.checked.borrow_mut().push(target.map(str::to_owned));
			let Some(target) = target else { return Ok(true) };
			let (_, has_std, passes) = self.target(target).expect("Clippy is only run for a target that was looked up");
			assert!(has_std, "Clippy was run for {target}, which has no standard library");
			Ok(*passes)
		}
	}

	/// Plans and runs what is listed: whether it passed, what it said, and what Clippy was run for.
	fn run(toolchain: &PseudoToolchain, listed: Option<&[&str]>) -> Result<(bool, String, Vec<Option<String>>), String> {
		let plan = Plan::of(listed.map(|l| l.iter().map(|&t| t.to_owned()).collect()), toolchain)?;
		let (mut out, mut err) = (Vec::new(), Vec::new());
		let passed = plan.run(toolchain, &mut Console::new(&mut out, &mut err))?;
		assert_eq!(out, b"");
		Ok((passed, String::from_utf8(err).unwrap(), toolchain.checked.take()))
	}

	fn names(targets: &[&str]) -> Vec<Option<String>> {
		targets.iter().map(|&t| Some(t.to_owned())).collect()
	}

	#[test]
	fn without_the_setting_clippy_runs_once_for_cargos_default() {
		assert_eq!(run(&PseudoToolchain::new(&[]), None), Ok((true, String::new(), vec![None])));
	}

	#[test]
	fn what_is_listed_is_what_is_checked_in_order() {
		let toolchain = PseudoToolchain::new(&[("linux", true, true), ("windows", true, true), ("mac", true, true)]);
		assert_eq!(run(&toolchain, Some(&["windows"])), Ok((true, "clippy for windows:\n".to_owned(), names(&["windows"]))));
		// The host by both its names is one target.
		let said = "clippy for windows:\nclippy for linux:\n".to_owned();
		assert_eq!(run(&toolchain, Some(&["windows", HOST, "linux"])), Ok((true, said, names(&["windows", "linux"]))));
	}

	#[test]
	fn a_target_that_fails_fails_the_check_and_the_rest_still_run() {
		let toolchain = PseudoToolchain::new(&[("linux", true, true), ("windows", true, false), ("mac", true, false)]);
		let said = "clippy for windows:\nclippy for linux:\nclippy for mac:\nclippy failed for windows, mac\n".to_owned();
		assert_eq!(run(&toolchain, Some(&["windows", "linux", "mac"])), Ok((false, said, names(&["windows", "linux", "mac"]))));
	}

	#[test]
	fn a_target_that_isnt_installed_fails_and_the_rest_still_run() {
		let toolchain = PseudoToolchain::new(&[("linux", true, true), ("windows", false, true)]);
		let (passed, said, checked) = run(&toolchain, Some(&["windows", HOST])).unwrap();
		assert!(!passed && said.contains("windows wasn't checked") && said.contains("`rustup target add windows`"), "{said}");
		assert_eq!(checked, names(&["linux"]));
	}

	#[test]
	fn an_unknown_target_is_an_error_before_anything_runs() {
		let toolchain = PseudoToolchain::new(&[("linux", true, true)]);
		assert_eq!(run(&toolchain, Some(&[HOST, "widnows"])), Err("targets lists \"widnows\": no such target".to_owned()));
		assert_eq!(toolchain.checked.take(), []);
	}

	#[test]
	fn the_setting_is_a_list_of_names() {
		let read = |value: &str| listed(format!("targets = {value}").parse::<toml_edit::DocumentMut>().unwrap().get(SETTING).unwrap(), "[t]");
		assert_eq!(read("[\"a\", \"b\"]"), Ok(vec!["a".to_owned(), "b".to_owned()]));
		for (value, problem) in [("\"a\"", "isn't a list"), ("[1]", "isn't a list"), ("[\"a\", true]", "isn't a list"), ("[]", "is empty")] {
			let failed = read(value).unwrap_err();
			assert!(failed.starts_with(&format!("[t]: targets {problem}")), "{failed}");
		}
	}
}
