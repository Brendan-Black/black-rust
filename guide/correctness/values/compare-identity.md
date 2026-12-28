# Rust: identity

- **The same file?** On Unix compare `(metadata.dev(), metadata.ino())` from `std::os::unix::fs::MetadataExt`, best from
  two open handles. `fs::canonicalize` resolves links and `..`, but not a second mount or a hard link.
- **`Path` equality compares the components as written.** `a/../b` isn't `b`, and a link isn't its target.
- **`str::to_lowercase` folds by Unicode's rules,** which are no file system's. Use `eq_ignore_ascii_case` where the
  format says ASCII.
