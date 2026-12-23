//! Which files the `.gitignore`s of a folder tree leave out, as
//! Playwright's `collectFiles` reads them (`runner/projectUtils.ts`): those
//! of the folder itself and below, not of its parents.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use ignore::gitignore::Gitignore;
use rustc_hash::FxHashMap;

pub struct GitIgnore {
  root: PathBuf,
  folders: RefCell<FxHashMap<PathBuf, Option<Gitignore>>>,
}

impl GitIgnore {
  #[must_use]
  pub fn below(root: &Path) -> Self {
    Self {
      root: root.to_path_buf(),
      folders: RefCell::default(),
    }
  }

  /// Whether `path`, or a folder it is in, is ignored. What is outside the
  /// root is not.
  #[must_use]
  pub fn ignores(&self, path: &Path, is_folder: bool) -> bool {
    let Ok(inside) = path.strip_prefix(&self.root) else {
      return false;
    };
    let mut at = self.root.clone();
    let mut parts = inside.components().peekable();
    while let Some(part) = parts.next() {
      at.push(part);
      if self.names(&at, is_folder || parts.peek().is_some()) {
        return true;
      }
    }
    false
  }

  /// Whether a rule leaves out `path` itself. The closest file that has
  /// one for it decides, as in git.
  fn names(&self, path: &Path, is_folder: bool) -> bool {
    let above = path
      .ancestors()
      .skip(1)
      .take_while(|folder| folder.starts_with(&self.root));
    for folder in above {
      let mut folders = self.folders.borrow_mut();
      let rules = folders.entry(folder.to_path_buf()).or_insert_with(|| {
        let file = folder.join(".gitignore");
        file.is_file().then(|| Gitignore::new(file).0)
      });
      match rules.as_ref().map(|rules| rules.matched(path, is_folder)) {
        Some(ignore::Match::Ignore(_)) => return true,
        Some(ignore::Match::Whitelist(_)) => return false,
        Some(ignore::Match::None) | None => {},
      }
    }
    false
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_closest_rule_decides_and_an_ignored_folder_takes_all_in_it() {
    let root = tempfile::tempdir().expect("tempdir");
    let write = |name: &str, text: &str| {
      let file = root.path().join(name);
      std::fs::create_dir_all(file.parent().expect("parent")).expect("folder");
      std::fs::write(file, text).expect("file");
    };
    write(".gitignore", "# built\ndist/\n*.gen.spec.ts\n");
    write("a/.gitignore", "!kept.gen.spec.ts\n");
    let git = GitIgnore::below(root.path());
    let ignores = |name: &str| git.ignores(&root.path().join(name), false);
    assert!(ignores("dist/deep/x.spec.ts"));
    assert!(ignores("a/x.gen.spec.ts"));
    assert!(!ignores("a/kept.gen.spec.ts"));
    assert!(!ignores("a/x.spec.ts"));
    assert!(!git.ignores(Path::new("/elsewhere/dist/x.spec.ts"), false));
  }
}
