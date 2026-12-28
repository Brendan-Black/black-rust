//! Where everything `cargo black` prints goes. A reader that has gone away (`cargo black check | head -1`) ends that
//! stream quietly, where `println!` would panic; the work carries on, so a `sync` is never left half done and the exit
//! code still says how it went. Any other failure to write is an error.

use std::fmt::Display;
use std::io::{ErrorKind, Write};

pub struct Console<'a> {
	out: Stream<'a>,
	err: Stream<'a>,
}

struct Stream<'a> {
	writer: &'a mut dyn Write,
	name: &'static str,
	/// The reader has gone: nothing more is written.
	closed: bool,
}

impl Stream<'_> {
	fn line(&mut self, line: impl Display) -> Result<(), String> {
		if self.closed {
			return Ok(());
		}
		match writeln!(self.writer, "{line}").and_then(|()| self.writer.flush()) {
			Err(e) if e.kind() == ErrorKind::BrokenPipe => {
				self.closed = true;
				Ok(())
			}
			written => written.map_err(|e| format!("writing {}: {e}", self.name)),
		}
	}
}

impl<'a> Console<'a> {
	/// `out` and `err` are standard output and standard error, outside tests.
	pub fn new(out: &'a mut dyn Write, err: &'a mut dyn Write) -> Self {
		Self { out: Stream { writer: out, name: "standard output", closed: false }, err: Stream { writer: err, name: "standard error", closed: false } }
	}

	/// A line on standard output.
	pub fn out(&mut self, line: impl Display) -> Result<(), String> {
		self.out.line(line)
	}

	/// A line on standard error.
	pub fn error(&mut self, line: impl Display) -> Result<(), String> {
		self.err.line(line)
	}
}

#[cfg(test)]
mod tests {
	use std::io;

	use super::*;

	/// A stream that fails every write this way, and counts them.
	struct Failing {
		kind: ErrorKind,
		writes: usize,
	}

	impl Write for Failing {
		fn write(&mut self, _: &[u8]) -> io::Result<usize> {
			self.writes += 1;
			Err(self.kind.into())
		}

		fn flush(&mut self) -> io::Result<()> {
			Ok(())
		}
	}

	#[test]
	fn lines_go_to_their_streams() {
		let (mut out, mut err) = (Vec::new(), Vec::new());
		let mut console = Console::new(&mut out, &mut err);
		console.out("one").unwrap();
		console.error(format_args!("{}", 2)).unwrap();
		assert_eq!((out.as_slice(), err.as_slice()), (b"one\n".as_slice(), b"2\n".as_slice()));
	}

	#[test]
	fn a_reader_that_has_gone_ends_its_stream_quietly() {
		let mut out = Failing { kind: ErrorKind::BrokenPipe, writes: 0 };
		let mut err = Vec::new();
		let mut console = Console::new(&mut out, &mut err);
		console.out("one").unwrap();
		console.out("two").unwrap();
		console.error("still heard").unwrap();
		assert_eq!(out.writes, 1);
		assert_eq!(err, b"still heard\n");
	}

	#[test]
	fn any_other_failure_to_write_is_an_error() {
		let mut out = Vec::new();
		let mut err = Failing { kind: ErrorKind::StorageFull, writes: 0 };
		let failed = Console::new(&mut out, &mut err).error("one").unwrap_err();
		assert!(failed.starts_with("writing standard error: "), "{failed}");
	}
}
