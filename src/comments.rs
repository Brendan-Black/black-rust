//! The project's comments in and around its black settings in `Cargo.toml`, which sync keeps while it writes the tables again.
//!
//! TOML has no comment that belongs to the table above it: `toml_edit` gives what follows a table's last key to the next
//! table's header. A table that sync moves, or one whose neighbour it replaces, would leave that comment behind or lose it.

use std::collections::BTreeMap;

use toml_edit::{DocumentMut, Item, RawString, Table, TableLike};

use crate::{LINTS_TABLE, PACKAGE_BLACK, WORKSPACE_BLACK, WORKSPACE_LINTS, each_table};

/// A table with a header, by its path of keys, and which one of that path it is, as `[[bin]]` can be there twice.
type TableId = (Vec<String>, usize);

/// The comments that follow the last key of a table, by the table they follow, in the manifest's order.
pub(crate) struct Tails(Vec<(TableId, String)>);

impl Tails {
	/// Takes the comments after the last keys of the manifest's tables out of it, so that a table can go between two others, or
	/// away, without them.
	///
	/// The comment that starts right under the last key is that table's, up to a blank line. One with no blank line before the
	/// next header is the header's. Where the next table is the lints, which are replaced, or both are black tables, only the
	/// paragraph right above the header is the header's.
	pub(crate) fn take(doc: &mut DocumentMut) -> Self {
		let mut tails = Vec::new();
		let order = in_order(doc);
		for pair in order.windows(2) {
			let [before, after] = pair else { continue };
			// The lints' own comments are replaced with them.
			if is_lints(before) {
				continue;
			}
			let whole = is_lints(after) || is_black(before) && is_black(after);
			each_header(doc, &mut |id, table| {
				if id == after {
					let prefix = text(table.decor().prefix());
					let split = if whole { blank_lines(prefix).last() } else { blank_lines(prefix).next() }.unwrap_or(0);
					let (tail, rest) = prefix.split_at(split);
					if has_comment(tail) {
						tails.push((before.clone(), tail.to_owned()));
						let rest = rest.to_owned();
						table.decor_mut().set_prefix(rest);
					}
				}
			});
		}
		// The end of the file stays its end, but for what follows a black table, which never stays last.
		if let Some(last) = order.last().filter(|id| is_black(id)) {
			let trailing = text(Some(doc.trailing())).to_owned();
			let (tail, rest) = trailing.split_at(blank_lines(&trailing).next().unwrap_or(trailing.len()));
			if has_comment(tail) {
				tails.push((last.clone(), tail.to_owned()));
				doc.set_trailing(rest);
			}
		}
		Self(tails)
	}

	/// Puts comments under the last key of the dotted `table`, before those that are there.
	pub(crate) fn add(&mut self, table: &str, comments: String) {
		if has_comment(&comments) {
			self.0.insert(0, (only(table), comments));
		}
	}

	/// Puts the comments back, each after its table, wherever that is now. Those of a table that is gone go after `fallback`.
	pub(crate) fn put(self, doc: &mut DocumentMut, fallback: &str) {
		let order = in_order(doc);
		let fallback = only(fallback);
		let mut placed: BTreeMap<usize, String> = BTreeMap::new();
		for (id, comments) in self.0 {
			let at = order.iter().position(|t| *t == id).or_else(|| order.iter().position(|t| *t == fallback)).unwrap_or(order.len() - 1);
			push_lines(placed.entry(at).or_default(), &comments);
		}
		for (at, mut comments) in placed {
			let Some(next) = order.get(at + 1) else {
				push_apart(&mut comments, text(Some(doc.trailing())));
				doc.set_trailing(comments);
				continue;
			};
			each_header(doc, &mut |id, table| {
				if id == next {
					push_apart(&mut comments, text(table.decor().prefix()));
					table.decor_mut().set_prefix(comments.as_str());
				}
			});
		}
	}
}

/// A setting as it is written: its key, the comments above it, its value with the comment at its end, and that comment.
pub(crate) struct Setting {
	pub(crate) key: String,
	pub(crate) above: String,
	pub(crate) value: String,
	pub(crate) after: String,
}

/// The settings in `table` that sync keeps, in its order, and the comments that none of them follows. The comments on a setting
/// it doesn't keep, the one at its end too, go above the next that it does.
/// Tables, inline ones too, are none of these.
pub(crate) fn settings(table: &dyn TableLike, keep: &dyn Fn(&str) -> bool) -> (Vec<Setting>, String) {
	let mut kept = Vec::new();
	let mut above = String::new();
	for (key, item) in table.iter() {
		let Some(value) = item.as_value().filter(|v| !v.is_inline_table()) else { continue };
		push_lines(&mut above, commented(table.key(key).and_then(|k| k.leaf_decor().prefix())));
		let after = commented(value.decor().suffix()).trim_end();
		if keep(key) {
			kept.push(Setting { key: key.to_owned(), above: std::mem::take(&mut above), value: value.to_string().trim().to_owned(), after: after.to_owned() });
		} else {
			push_lines(&mut above, after.trim_start());
		}
	}
	(kept, above)
}

/// The comments above the header of the table `name` in `parent`, and at the header's end; for an inline table, its key's.
pub(crate) fn of_header(parent: Option<&dyn TableLike>, name: &str) -> (String, String) {
	let (above, after) = match parent.and_then(|p| p.get(name)) {
		Some(Item::Table(table)) if !table.is_dotted() => (table.decor().prefix(), table.decor().suffix()),
		Some(Item::Value(value)) => (parent.and_then(|p| p.key(name)).and_then(|k| k.leaf_decor().prefix()), value.decor().suffix()),
		_ => (None, None),
	};
	let mut lines = String::new();
	push_lines(&mut lines, commented(above));
	(lines, commented(after).trim_end().to_owned())
}

/// Adds comments on lines of their own, without the indentation of what they stood above.
pub(crate) fn push_lines(out: &mut String, comments: &str) {
	out.push_str(comments.trim_end_matches([' ', '\t']));
	if !out.is_empty() && !out.ends_with('\n') {
		out.push('\n');
	}
}

/// Adds what stands before the next table, with a blank line first.
fn push_apart(out: &mut String, next: &str) {
	if blank_lines(next).next() != Some(0) {
		out.push('\n');
	}
	out.push_str(next);
}

fn text(raw: Option<&RawString>) -> &str {
	raw.and_then(RawString::as_str).unwrap_or("")
}

/// What stands beside a key, a value or a header, if there is a comment in it: blank space alone is sync's to lay out.
fn commented(raw: Option<&RawString>) -> &str {
	Some(text(raw)).filter(|t| has_comment(t)).unwrap_or("")
}

/// Whether there is a comment in the space between TOML's tokens, where a `#` is nothing else.
fn has_comment(space: &str) -> bool {
	space.contains('#')
}

/// Where each blank line in `space` starts.
fn blank_lines(space: &str) -> impl Iterator<Item = usize> {
	space
		.split_inclusive('\n')
		.scan(0, |end, line| {
			let start = *end;
			*end += line.len();
			Some((start, line))
		})
		.filter(|(_, line)| line.ends_with('\n') && line.trim().is_empty())
		.map(|(start, _)| start)
}

fn is_under((path, _): &TableId, table: &str) -> bool {
	let mut path = path.iter();
	table.split('.').all(|part| path.next().is_some_and(|p| p == part))
}

fn is_black(id: &TableId) -> bool {
	is_under(id, PACKAGE_BLACK) || is_under(id, WORKSPACE_BLACK)
}

fn is_lints(id: &TableId) -> bool {
	is_under(id, LINTS_TABLE) || is_under(id, WORKSPACE_LINTS)
}

/// The only table of that dotted path.
fn only(table: &str) -> TableId {
	(table.split('.').map(str::to_owned).collect(), 0)
}

/// Calls `visit` on the root table and on every table with a header, in no particular order.
fn each_header(doc: &mut DocumentMut, visit: &mut dyn FnMut(&TableId, &mut Table)) {
	let mut seen: BTreeMap<Vec<String>, usize> = BTreeMap::new();
	each_table(doc.as_table_mut(), &mut Vec::new(), &mut |path, table| {
		if path.is_empty() || (!table.is_implicit() && !table.is_dotted() && table.position().is_some()) {
			let path: Vec<String> = path.iter().map(|key| key.get().to_owned()).collect();
			let nth = seen.entry(path.clone()).or_default();
			visit(&(path, *nth), table);
			*nth += 1;
		}
	});
}

/// The root table, then every table with a header, in the manifest's order.
fn in_order(doc: &mut DocumentMut) -> Vec<TableId> {
	let mut tables = Vec::new();
	each_header(doc, &mut |id, table| tables.push((if id.0.is_empty() { None } else { table.position() }, id.clone())));
	tables.sort_by_key(|(position, _)| *position);
	tables.into_iter().map(|(_, id)| id).collect()
}
