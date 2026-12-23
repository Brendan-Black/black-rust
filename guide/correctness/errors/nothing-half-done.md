# Rust: atomic writes

Write to a temporary file in the same directory, `sync_all` it, then `fs::rename` it over the original. `fs::write` on
the real path leaves a truncated file if it fails partway.

If the write must survive a power cut, flush the directory as well, after the rename: `File::open(dir)?.sync_all()?` on
Unix. The rename is a change to the directory, and until that reaches the disk, a power cut can bring the old file back.

`tempfile`'s `NamedTempFile::persist` is only the rename. It flushes neither the file nor the directory, so call
`as_file().sync_all()` before it, and flush the directory after it where that matters.
