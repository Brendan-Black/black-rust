# Rust: atomic writes

Write to a temporary file in the same directory, `sync_all` it, then `fs::rename` it over the original. `fs::write` on
the real path leaves a truncated file if it fails partway.

If the write must survive a power cut, flush the directory as well, after the rename: `File::open(dir)?.sync_all()?` on
Unix. The rename is a change to the directory, and until that reaches the disk, a power cut can bring the old file back.

`tempfile`'s `NamedTempFile::persist` is only the rename. It flushes neither the file nor the directory, so call
`as_file().sync_all()` before it, and flush the directory after it where that matters.

- **Permissions.** The new file has the temporary one's: `file.set_permissions(old.permissions())` before the rename.
  `NamedTempFile` makes its file readable by its owner only.
- **Nothing should be there yet?** `File::create_new(path)`; or, for a file that must appear complete,
  `fs::hard_link(tmp, path)` and then remove `tmp`. Both fail if the name is taken, where `fs::rename` replaces it.
- **Not an ordinary file?** Open it and write. `metadata(path)?.is_file()` is false for a pipe or a device.
- **`Drop` is no guarantee.** It doesn't run on a kill, on `process::exit`, or with `panic = "abort"`, and it can't
  return an error. A `BufWriter` that is dropped loses the error of its last write: call `flush()` or `into_inner()`.
