//! Constants repeated across the packages of a workspace: the same name with the same value, defined in more than one of
//! them. Whether that is one concept defined twice is less plain than within a package, as sharing it takes a crate that all
//! its users depend on; so it has a level of its own, a warning by default. What helps most is to know that such a crate is
//! there already: that one of the definitions is public in a crate that another of the packages depends on.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use super::{CRATE_ROOT, Constant, Level, Place, Value, is_binary_root, module_of};
use crate::sources::{Source, is_test, item_attrs};

/// A package of the workspace, and the constants its non-test code defines.
pub struct Package {
	pub name: String,
	/// Its library's name in code (`black_hash`), if it has a library.
	pub library: Option<String>,
	/// The names of the workspace's packages it depends on, but for development or its build script.
	pub dependencies: Vec<String>,
	pub constants: Vec<Constant>,
}

/// A constant that several packages define.
pub struct Repeated<'a> {
	pub name: &'a str,
	pub value: &'a Value,
	/// How many packages define it; one may do so more than once.
	pub packages: usize,
	pub level: Level,
	pub places: Vec<&'a Place>,
	/// The definition that most of the other packages could use as they are.
	pub usable: Option<Usable<'a>>,
}

/// A definition that is public in a crate that some of the other packages depend on.
pub struct Usable<'a> {
	/// How those packages name it: `black_hash::names::SHA1`.
	pub path: String,
	pub dependents: Vec<&'a str>,
}

/// Every constant that more than one of these packages defines with one name and value. One in a module where the level is
/// "allow" isn't counted; the rest have the most severe of their modules' levels.
pub fn repeated(packages: &[Package]) -> Vec<Repeated<'_>> {
	let mut defined: BTreeMap<(&Value, &str), Vec<(&Package, &Place)>> = BTreeMap::new();
	for package in packages {
		for Constant { value, name, place } in &package.constants {
			if place.settings.across != Level::Allow {
				defined.entry((value, name)).or_default().push((package, place));
			}
		}
	}
	defined
		.into_iter()
		.filter_map(|((value, name), places)| {
			let packages = places.iter().map(|(package, _)| &package.name).collect::<BTreeSet<_>>().len();
			let level = places.iter().map(|(_, place)| place.settings.across).max()?;
			let usable = usable(&places);
			(packages > 1).then(|| Repeated { name, value, packages, level, places: places.into_iter().map(|(_, place)| place).collect(), usable })
		})
		.collect()
}

/// Of the definitions other packages can use as they are, the one that most can, and the first of those that tie.
fn usable<'a>(places: &[(&'a Package, &'a Place)]) -> Option<Usable<'a>> {
	let mut best: Option<Usable> = None;
	for (owner, place) in places {
		let (Some(library), Some(exported)) = (&owner.library, &place.exported) else { continue };
		let dependents: BTreeSet<&str> = places.iter().filter(|(user, _)| user.dependencies.contains(&owner.name)).map(|(user, _)| user.name.as_str()).collect();
		if dependents.len() > best.as_ref().map_or(0, |b| b.dependents.len()) {
			let path = [library.as_str()].into_iter().chain(exported.iter().map(String::as_str)).collect::<Vec<_>>().join("::");
			best = Some(Usable { path, dependents: dependents.into_iter().collect() });
		}
	}
	best
}

/// What another crate can name in a package's library: the modules and items it can reach, by where they are defined, and the
/// path it reaches each by. Both leave out the crate's name.
pub struct Exports(BTreeMap<Vec<String>, Vec<String>>);

impl Exports {
	/// Follows `pub mod` and `pub use` from the library's root file. What is re-exported from another crate leads nowhere.
	pub fn of(package_dir: &Path, parsed: &[Source]) -> Self {
		let mut declared = BTreeMap::new();
		for source in parsed {
			if let Some(module) = library_module(package_dir, &source.path) {
				declarations(&source.syntax.items, &module, &mut declared);
			}
		}
		let mut exports = BTreeMap::from([(Vec::new(), Vec::new())]);
		let mut reached = VecDeque::from([Vec::new()]);
		while let Some(at) = reached.pop_front() {
			let Some(path) = exports.get(&at).cloned() else { continue };
			let mut next: Vec<(Vec<String>, Vec<String>)> = Vec::new();
			for (target, name) in declared.get(&at).into_iter().flatten() {
				next.push((target.clone(), path.iter().chain(name).cloned().collect()));
			}
			// What was reached may itself be a re-export, by the module it was named in: the same path leads on to its target.
			if let Some((last, module)) = at.split_last() {
				for (target, name) in declared.get(module).into_iter().flatten() {
					match name {
						Some(name) if name == last => next.push((target.clone(), path.clone())),
						Some(_) => {}
						None => next.push(([target.as_slice(), std::slice::from_ref(last)].concat(), path.clone())),
					}
				}
			}
			for (target, path) in next {
				// The first way to a place is one of the shortest, and is the one kept.
				if !exports.contains_key(&target) {
					exports.insert(target.clone(), path);
					reached.push_back(target);
				}
			}
		}
		Self(exports)
	}

	/// The path by which another crate names a `pub` item of this module.
	pub fn path_of(&self, module: &[String], name: &str) -> Option<Vec<String>> {
		let item = [name.to_owned()];
		let through_module = || self.0.get(module).map(|path| [path.as_slice(), &item].concat());
		self.0.get(&[module, &item].concat()).cloned().or_else(through_module)
	}
}

/// What a module makes public of what is defined elsewhere: where that is, and its name here, or none for all that is in it
/// (`pub use names::*`).
type Declarations = BTreeMap<Vec<String>, Vec<(Vec<String>, Option<String>)>>;

/// Adds what the `pub mod` and `pub use` items among `items`, the items of `module`, declare, and those of the modules inside.
fn declarations(items: &[syn::Item], module: &[String], out: &mut Declarations) {
	for item in items.iter().filter(|item| !is_test(item_attrs(item))) {
		match item {
			syn::Item::Mod(inner) => {
				let name = inner.ident.to_string();
				let path = [module, std::slice::from_ref(&name)].concat();
				if let Some((_, items)) = &inner.content {
					declarations(items, &path, out);
				}
				if is_exported(&inner.vis) {
					out.entry(module.to_vec()).or_default().push((path, Some(name)));
				}
			}
			syn::Item::Use(used) if is_exported(&used.vis) => re_exports(&used.tree, module, module.to_vec(), out),
			_ => {}
		}
	}
}

/// Adds what a `pub use` in `module` re-exports; `from` is the path so far.
fn re_exports(tree: &syn::UseTree, module: &[String], mut from: Vec<String>, out: &mut Declarations) {
	let mut add = |target: Vec<String>, name: Option<String>| out.entry(module.to_vec()).or_default().push((target, name));
	match tree {
		syn::UseTree::Path(path) => {
			match path.ident.to_string().as_str() {
				CRATE_ROOT => from.clear(),
				"self" => {}
				"super" => drop(from.pop()),
				name => from.push(name.to_owned()),
			}
			re_exports(&path.tree, module, from, out);
		}
		syn::UseTree::Name(name) => {
			let name = name.ident.to_string();
			from.push(name.clone());
			add(from, Some(name));
		}
		syn::UseTree::Rename(renamed) => {
			from.push(renamed.ident.to_string());
			add(from, Some(renamed.rename.to_string()));
		}
		syn::UseTree::Glob(_) => add(from, None),
		syn::UseTree::Group(group) => group.items.iter().for_each(|tree| re_exports(tree, module, from.clone(), out)),
	}
}

/// Whether an item is `pub` without a limit such as `pub(crate)`.
pub fn is_exported(vis: &syn::Visibility) -> bool {
	matches!(vis, syn::Visibility::Public(_))
}

/// The module that a file is in the package's library, by where it is. None if it is a binary's own, or at the root but not
/// the library's root file.
pub fn library_module(package_dir: &Path, file: &Path) -> Option<Vec<String>> {
	let module = module_of(package_dir, file);
	let in_library = if module.is_empty() { file == package_dir.join(LIBRARY) } else { !is_binary_root(package_dir, file) };
	in_library.then_some(module)
}

/// The root file of a package's library.
const LIBRARY: &str = "src/lib.rs";

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::super::{Policy, Settings, findings};
	use super::*;

	/// A package with a library, these files, each by its path in the package, and these settings.
	fn package_with(name: &str, dependencies: &[&str], files: &[(&str, &str)], settings: Settings) -> Package {
		let dir = Path::new(name);
		let parsed: Vec<Source> =
			files.iter().map(|(path, text)| Source { path: dir.join(path), text: (*text).to_owned(), syntax: syn::parse_file(text).unwrap() }).collect();
		let constants = findings(dir, &parsed, &Policy::new(settings, Vec::new())).named;
		Package { name: name.to_owned(), library: Some(name.replace('-', "_")), dependencies: dependencies.iter().map(|d| (*d).to_owned()).collect(), constants }
	}

	fn package(name: &str, dependencies: &[&str], files: &[(&str, &str)]) -> Package {
		package_with(name, dependencies, files, Settings::default())
	}

	/// Which definition the others can use, and who they are.
	fn usable_in(packages: &[Package]) -> Option<(String, Vec<String>)> {
		let found = repeated(packages);
		assert_eq!(found.len(), 1);
		found[0].usable.as_ref().map(|u| (u.path.clone(), u.dependents.iter().map(|d| (*d).to_owned()).collect()))
	}

	const PRIVATE: &str = "const HEAD: &str = \"HEAD\";";
	const PUBLIC: &str = "pub const HEAD: &str = \"HEAD\";";

	#[test]
	fn a_constant_in_two_packages_is_a_warning() {
		let packages = [package("a", &[], &[("src/x.rs", PRIVATE), ("src/y.rs", PRIVATE)]), package("b", &[], &[("src/lib.rs", PRIVATE)])];
		let found = repeated(&packages);
		assert_eq!(found.len(), 1);
		assert_eq!((found[0].name, found[0].packages, found[0].level), ("HEAD", 2, Level::Warn));
		let files: Vec<PathBuf> = found[0].places.iter().map(|p| p.file.clone()).collect();
		assert_eq!(files, ["a/src/x.rs", "a/src/y.rs", "b/src/lib.rs"].map(PathBuf::from));
	}

	#[test]
	fn one_package_or_another_name_or_value_is_not_reported() {
		let twice = package("a", &[], &[("src/x.rs", PRIVATE), ("src/y.rs", PRIVATE)]);
		for other in ["const TIP: &str = \"HEAD\";", "const HEAD: &str = \"head\";", "const HEAD: &[u8] = b\"HEAD\";", "fn f() { g(\"HEAD\"); }"] {
			assert!(repeated(&[package("b", &[], &[("src/lib.rs", other)])]).is_empty());
			assert!(repeated(&[package("a", &[], &[("src/x.rs", PRIVATE)]), package("b", &[], &[("src/lib.rs", other)])]).is_empty(), "{other}");
		}
		assert!(repeated(&[twice]).is_empty());
	}

	#[test]
	fn the_setting_changes_the_level_or_leaves_a_package_out() {
		let at = |level| Settings { across: Some(level), ..Settings::default() };
		let file = [("src/lib.rs", PRIVATE)];
		let with = |level| [package("a", &[], &file), package_with("b", &[], &file, at(level))];
		assert_eq!(repeated(&with(Level::Deny))[0].level, Level::Deny);
		assert!(repeated(&with(Level::Allow)).is_empty());
		// So does turning the whole check off.
		let off = Settings { level: Some(Level::Allow), ..Settings::default() };
		assert!(repeated(&[package("a", &[], &file), package_with("b", &[], &file, off)]).is_empty());
	}

	#[test]
	fn a_public_definition_in_a_dependency_is_named() {
		let names = [("src/lib.rs", "pub mod refs;"), ("src/refs.rs", "pub mod names;"), ("src/refs/names.rs", PUBLIC)];
		let packages =
			[package("cli", &["my-core"], &[("src/main.rs", PRIVATE)]), package("my-core", &[], &names), package("web", &["my-core"], &[("src/lib.rs", PRIVATE)])];
		assert_eq!(usable_in(&packages), Some(("my_core::refs::names::HEAD".to_owned(), vec!["cli".to_owned(), "web".to_owned()])));
		// In a module written in place, and at the root.
		for (text, path) in [("pub mod refs { pub const HEAD: &str = \"HEAD\"; }", "a::refs::HEAD"), (PUBLIC, "a::HEAD")] {
			let packages = [package("a", &[], &[("src/lib.rs", text)]), package("b", &["a"], &[("src/lib.rs", PRIVATE)])];
			assert_eq!(usable_in(&packages).map(|(path, _)| path), Some(path.to_owned()));
		}
	}

	#[test]
	fn a_re_exported_definition_is_named_as_others_name_it() {
		for (root, path) in [
			("mod refs; pub use refs::HEAD;", "a::HEAD"),
			("mod refs; pub use self::refs::{HEAD as TIP, other};", "a::TIP"),
			("mod refs; pub mod names { pub use crate::refs::*; }", "a::names::HEAD"),
			("mod refs; pub mod names { pub use super::refs::HEAD; }", "a::names::HEAD"),
			("mod refs; mod inner { pub use super::refs; } pub use inner::refs as r;", "a::r::HEAD"),
			("mod refs; mod inner { pub use super::refs::*; } pub use inner::HEAD;", "a::HEAD"),
		] {
			let packages = [package("a", &[], &[("src/lib.rs", root), ("src/refs.rs", PUBLIC)]), package("b", &["a"], &[("src/lib.rs", PRIVATE)])];
			assert_eq!(usable_in(&packages).map(|(path, _)| path), Some(path.to_owned()), "{root}");
		}
	}

	#[test]
	fn the_definition_most_can_use_is_the_one_named() {
		let lib = [("src/lib.rs", PUBLIC)];
		let packages = [package("a", &[], &lib), package("b", &["a"], &lib), package("c", &["a", "b"], &lib)];
		assert_eq!(usable_in(&packages).map(|(path, _)| path), Some("a::HEAD".to_owned()));
	}

	#[test]
	fn a_definition_the_others_cannot_name_is_not() {
		let user = || package("b", &["a"], &[("src/lib.rs", PRIVATE)]);
		for files in [
			&[("src/lib.rs", PRIVATE)][..],
			&[("src/lib.rs", "pub(crate) const HEAD: &str = \"HEAD\";")],
			// In a private module, or in a file no module declares.
			&[("src/lib.rs", "mod refs;"), ("src/refs.rs", PUBLIC)],
			&[("src/lib.rs", "pub(crate) mod refs { pub mod names; }"), ("src/refs/names.rs", PUBLIC)],
			&[("src/lib.rs", ""), ("src/refs.rs", PUBLIC)],
			&[("src/lib.rs", "mod refs; pub(crate) use refs::HEAD; pub use other::HEAD;"), ("src/refs.rs", PUBLIC)],
			// In a function, or in a binary beside the library.
			&[("src/lib.rs", "pub fn f() { pub const HEAD: &str = \"HEAD\"; }")],
			&[("src/lib.rs", ""), ("src/main.rs", PUBLIC)],
			&[("src/lib.rs", ""), ("src/bin/tool/main.rs", PUBLIC)],
		] {
			assert_eq!(usable_in(&[package("a", &[], files), user()]), None, "{files:?}");
		}
		// Nobody depends on it.
		assert_eq!(usable_in(&[package("a", &[], &[("src/lib.rs", PUBLIC)]), package("b", &[], &[("src/lib.rs", PRIVATE)])]), None);
	}
}
