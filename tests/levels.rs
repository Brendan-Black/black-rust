//! `check` itself on a small package, at each level of a setting.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CARGO_BLACK: &str = env!("CARGO_BIN_EXE_cargo-black");

/// The manifest of a second package in the workspace, where a test has one.
const MEMBER: &str = "b/Cargo.toml";

/// A package of its own, in a folder of the test's own.
struct Package<'a> {
	dir: PathBuf,
	files: Vec<(&'a str, &'a str)>,
}

impl<'a> Package<'a> {
	/// A package named `a`, with these files beside its manifest, each by its path.
	fn new(folder: &str, files: &[(&'a str, &'a str)]) -> Self {
		Self { dir: Path::new(env!("CARGO_TARGET_TMPDIR")).join(folder), files: files.to_vec() }
	}

	fn write(&self, path: &str, contents: &str) {
		let path = self.dir.join(path);
		fs::create_dir_all(path.parent().expect("a file in the package has a folder")).expect("the test's own directory is writable");
		fs::write(path, contents).expect("the test's own directory is writable");
	}

	/// Runs cargo black in the package and returns whether it passed, and what it said.
	fn black(&self, args: &[&str]) -> (bool, String) {
		let ran = Command::new(CARGO_BLACK).args(args).current_dir(&self.dir).env_remove("CARGO_TARGET_DIR").output().expect("cargo black was built for this test");
		(ran.status.success(), String::from_utf8_lossy(&ran.stderr).into_owned())
	}

	/// Writes the package, with this at the end of its manifest, syncs it, then runs `cargo black` with `args`.
	fn check(&self, setting: &str, args: &[&str]) -> (bool, String) {
		self.files.iter().for_each(|(path, contents)| self.write(path, contents));
		let members = if self.files.iter().any(|(path, _)| *path == MEMBER) { "\"b\"" } else { "" };
		let package = "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
		self.write("Cargo.toml", &format!("{package}\n[workspace]\nmembers = [{members}]\n{setting}"));
		let (synced, said) = self.black(&["sync"]);
		assert!(synced, "{said}");
		self.black(args)
	}
}

/// Checks that `setting` gives a finding its level: `found` starts it, `at` is its place, and `counted` is the line for one
/// that isn't listed.
fn has_levels(package: &Package, setting: &str, found: &str, at: &str, counted: &str) {
	let set = |level: &str| format!("\n[workspace.metadata.black]\n{setting} = \"{level}\"\n");
	let (passed, said) = package.check("", &["check"]);
	assert!(passed && said.contains(counted) && !said.contains(found), "{said}");
	let (passed, said) = package.check("", &["check", "--warnings"]);
	assert!(passed && said.contains(&format!("warning: {found}")) && said.contains(at), "{said}");
	let (passed, said) = package.check(&set("deny"), &["check"]);
	assert!(!passed && said.contains(&format!("error: {found}")), "{said}");
	let (passed, said) = package.check(&set("allow"), &["check", "--warnings"]);
	assert!(passed && !said.contains(found) && !said.contains(counted), "{said}");
}

#[test]
fn unbounded_reads_at_each_level() {
	let package = Package::new("levels", &[("src/lib.rs", "/// Reads it.\npub fn f() -> std::io::Result<Vec<u8>> {\n\tstd::fs::read(\"a\")\n}\n")]);
	has_levels(&package, "unbounded-reads", "unbounded `fs::read`", "src/lib.rs:3:2", "1 unbounded read(s) that only warn");
}

#[test]
fn printing_is_an_error_outside_test_code() {
	let print = "/// Prints it.\npub fn f() {\n\tprintln!(\"a\");\n}\n";
	let package = Package::new("prints", &[("src/lib.rs", print)]);
	let (passed, said) = package.check("", &["check"]);
	assert!(!passed && said.contains("error: `println!`") && said.contains("src/lib.rs:3:2"), "{said}");

	// A helper beside the tests, and an example: neither Clippy nor cargo black minds.
	let example = "fn main() {\n\tprintln!(\"a\");\n}\n";
	let test = "fn helper() {\n\teprintln!(\"a\");\n}\n\n#[test]\nfn t() {\n\thelper();\n}\n";
	let package = Package::new("prints_in_tests", &[("src/lib.rs", "\n"), ("tests/t.rs", test), ("examples/e.rs", example)]);
	let (passed, said) = package.check("", &["check"]);
	assert!(passed && !said.contains("may print"), "{said}");
}

#[test]
fn lossy_bytes_at_each_level() {
	let lossy = "/// Writes it.\npub fn f(b: &[u8]) -> Vec<u8> {\n\tlet text = String::from_utf8_lossy(b);\n\ttext.as_bytes().to_vec()\n}\n";
	let package = Package::new("lossy", &[("src/lib.rs", lossy)]);
	has_levels(&package, "lossy-bytes", "lossy text turned into bytes by `.as_bytes()`", "src/lib.rs:4:7", "1 lossy text(s) turned into bytes that only warn");
}

#[test]
fn constants_across_packages_at_each_level() {
	let constant = "/// The variable.\npub const HOME: &str = \"HOME\";\n";
	let alone = "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n";
	let depends = format!("{alone}a = {{ path = \"..\" }}\n");
	let package = Package::new("across", &[("src/lib.rs", constant), ("b/src/lib.rs", constant), (MEMBER, &depends)]);
	let found = "constant HOME is defined in 2 packages as \"HOME\"; `a::HOME` is public, and its crate is a dependency of b";
	has_levels(&package, "magic-strings-across-packages", found, "b/src/lib.rs:2:24", "1 constant(s) repeated across packages that only warn");

	let package = Package::new("across_alone", &[("src/lib.rs", constant), ("b/src/lib.rs", constant), (MEMBER, alone)]);
	let (passed, said) = package.check("", &["check", "--warnings"]);
	assert!(passed && said.contains("none is public in a crate that another of them depends on"), "{said}");
}

/// A target rustc knows and rustup has no standard library for, so it is never installed.
const NOT_INSTALLED: &str = "riscv32-wrs-vxworks";

#[test]
fn the_targets_listed_are_the_ones_checked() {
	let test = "#[test]\nfn t() {\n\tlet unused = 1;\n}\n";
	// Cargo's default is a target that can't be checked here, so only a run for the one listed can find anything.
	let config = format!("[build]\ntarget = \"{NOT_INSTALLED}\"\n");
	let package = Package::new("targets", &[("src/lib.rs", "\n"), ("tests/t.rs", test), (".cargo/config.toml", &config)]);
	let set = |targets: &str| format!("\n[workspace.metadata.black]\ntargets = [{targets}]\n");

	let (passed, said) = package.check("", &["check"]);
	assert!(!passed && !said.contains("unused variable") && !said.contains("clippy for"), "{said}");

	let (passed, said) = package.check(&set("\"host-tuple\""), &["check"]);
	assert!(!passed && said.contains("unused variable") && said.contains("clippy for ") && said.contains("clippy failed for "), "{said}");

	package.write("tests/t.rs", "#[test]\nfn t() {}\n");
	let (passed, said) = package.black(&["check"]);
	assert!(passed && !said.contains("clippy failed for "), "{said}");

	package.write("tests/t.rs", test);
	let (passed, said) = package.check(&set(&format!("\"{NOT_INSTALLED}\", \"host-tuple\"")), &["check"]);
	assert!(!passed && said.contains("unused variable") && said.contains(&format!("`rustup target add {NOT_INSTALLED}`")), "{said}");
}

#[test]
fn targets_that_cant_be_checked_are_errors() {
	let package = Package::new(
		"wrong_targets",
		&[("src/lib.rs", "\n"), ("b/src/lib.rs", "\n"), (MEMBER, "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")],
	);
	let (passed, said) = package.check("\n[workspace.metadata.black]\ntargets = [\"x86_64-widnows\"]\n", &["check"]);
	assert!(!passed && said.contains("targets lists \"x86_64-widnows\"") && !said.contains("clippy for"), "{said}");

	// In a package of a workspace, where nothing would read them.
	let (passed, said) = package.check("\n[package.metadata.black]\ntargets = [\"host-tuple\"]\n", &["check"]);
	assert!(!passed && said.contains("has no effect in a workspace"), "{said}");
}
