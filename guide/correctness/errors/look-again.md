# Rust: look again

- **`Path::exists` is false when it couldn't tell.** `path.try_exists()?` separates "no" from "couldn't look". Better,
  do the thing and match on `ErrorKind::NotFound`: `if path.exists() { read(path) }` has a gap in the middle.
- **Create as new:** `File::create_new(path)`, or `OpenOptions::new().write(true).create_new(true)`. `File::create`
  empties whatever is there.
- **Ask the handle:** `file.metadata()?` after opening, not `fs::metadata(path)` before.
- **In memory,** make the check and the change under one lock guard, or use `compare_exchange` or a map's `entry`.
