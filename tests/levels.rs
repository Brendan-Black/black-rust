//! `check` itself on a small package, at each level of a setting.

use std::fs;
use std::path::Path;
use std::process::Command;

const CARGO_BLACK: &str = env!("CARGO_BIN_EXE_cargo-black");

/// Runs cargo black in the package and returns whether it passed, and what it said.
fn black(package: &Path, args: &[&str]) -> (bool, String) {
	let ran = Command::new(CARGO_BLACK).args(args).current_dir(package).env_remove("CARGO_TARGET_DIR").output().expect("cargo black was built for this test");
	(ran.status.success(), String::from_utf8_lossy(&ran.stderr).into_owned())
}

fn write(package: &Path, path: &str, contents: &str) {
	fs::write(package.join(path), contents).expect("the test's own directory is writable");
}

#[test]
fn unbounded_reads_at_each_level() {
	let package = Path::new(env!("CARGO_TARGET_TMPDIR")).join("levels");
	fs::create_dir_all(package.join("src")).unwrap();
	let manifest = |setting: &str| format!("[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n{setting}");
	write(&package, "src/lib.rs", "/// Reads it.\npub fn f() -> std::io::Result<Vec<u8>> {\n\tstd::fs::read(\"a\")\n}\n");
	let check = |setting: &str, args: &[&str]| {
		write(&package, "Cargo.toml", &manifest(setting));
		let (synced, said) = black(&package, &["sync"]);
		assert!(synced, "{said}");
		black(&package, args)
	};
	let found = "unbounded `fs::read`";
	let counted = "1 unbounded read(s) that only warn";

	let (passed, said) = check("", &["check"]);
	assert!(passed && said.contains(counted) && !said.contains(found), "{said}");
	let (passed, said) = check("", &["check", "--warnings"]);
	assert!(passed && said.contains(&format!("warning: {found}")) && said.contains("src/lib.rs:3:2"), "{said}");
	let (passed, said) = check("\n[workspace.metadata.black]\nunbounded-reads = \"deny\"\n", &["check"]);
	assert!(!passed && said.contains(&format!("error: {found}")), "{said}");
	let (passed, said) = check("\n[workspace.metadata.black]\nunbounded-reads = \"allow\"\n", &["check", "--warnings"]);
	assert!(passed && !said.contains("unbounded"), "{said}");
}
