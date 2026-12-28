//! The binary itself, with its output closed or full.

use std::process::{Command, Stdio};

const CARGO_BLACK: &str = env!("CARGO_BIN_EXE_cargo-black");
const VERSION_FLAG: &str = "--version";

/// The writing end of a pipe nobody reads, as `| head` leaves it once it has what it wants.
fn closed() -> Stdio {
	let (reader, writer) = std::io::pipe().expect("a pipe needs only two free file descriptors");
	drop(reader);
	writer.into()
}

#[test]
fn closed_standard_output_ends_quietly() {
	let ran = Command::new(CARGO_BLACK).arg(VERSION_FLAG).stdout(closed()).output().unwrap();
	assert_eq!(ran.status.code(), Some(0));
	assert_eq!(String::from_utf8_lossy(&ran.stderr), "");
}

#[test]
fn closed_standard_error_keeps_the_exit_code() {
	// No subcommand: the usage goes to standard error, and the exit code is 2. A panic would make it 101.
	let ran = Command::new(CARGO_BLACK).stderr(closed()).output().unwrap();
	assert_eq!(ran.status.code(), Some(2));
}

#[cfg(target_os = "linux")]
#[test]
fn full_standard_output_is_reported() {
	let full = std::fs::File::options().write(true).open("/dev/full").unwrap();
	let ran = Command::new(CARGO_BLACK).arg(VERSION_FLAG).stdout(full).output().unwrap();
	assert_eq!(ran.status.code(), Some(1));
	let said = String::from_utf8_lossy(&ran.stderr);
	assert!(said.contains("writing standard output"), "{said}");
}
