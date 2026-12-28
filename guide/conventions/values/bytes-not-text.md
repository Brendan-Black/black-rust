# Rust: bytes aren't text

A path is an `OsStr`, and a file's content is `[u8]`. Either may not be UTF-8. Keep them as they are for as long as you
work with them, and convert only to show them. Text your own code wrote as UTF-8 is a `String` from the start.

- **`from_utf8_lossy`, `to_string_lossy`, and `Path::display` are for people.** They turn every bad byte into the same
  `�`, so two names become one, and the result opens another file, or none. Never write it back, compare with it, or
  look something up by it.
- **Need a `&str`?** `str::from_utf8(bytes)?` or `path.to_str()`, and treat the failure as an error that names the
  input.
- **On Unix,** `OsStrExt` (`as_bytes`, `from_bytes`) goes between bytes and paths without loss.
- **Take `impl AsRef<Path>`** for a path, not `&str` ([least interface](../design/least-interface.md)).

Test with a name that isn't UTF-8 (`b"caf\xe9"`), and with two that differ only in the bad byte.

`cargo black check` lists lossy text that is turned back into bytes or into a path
([README](../../../README.md#lossy-bytes)). Where that is right, as for a terminal, say why: `// lossy: <reason>`.
