//! Path resolution for the in-memory file map. chisel's own rules ([`resolve`]): only relative and
//! absolute specifiers, the `.ts` / `.js` / `/index.ts` fallback, and a bare specifier is an error.
//! A client that has rules of its own (packages, a built-in module, `.mts`) resolves the imports
//! itself through [`crate::Hooks::resolve`]: each `(importer, specifier)` is asked once, and what
//! it answers is the module, else chisel's rules decide ([`Resolver`]). A client that reads its
//! modules as the bundle needs them gives [`crate::Hooks::load`]: a key the map does not have is
//! asked of it, once.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;

/// What a client's resolver says of one import ([`crate::Hooks::resolve`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// The module is the file of the map (`Input.files`) under this key.
    File(String),
    /// chisel's own rules decide ([`resolve`]), the asset imports among them.
    Default,
    /// The import does not resolve: why, in the client's words. The build fails at the import.
    Error(String),
}

/// Why an import did not resolve.
#[derive(Debug, Clone)]
pub enum Miss {
    /// chisel's rules found no module: the caller may take the specifier for an asset.
    NotFound(String),
    /// The client's resolver refused it, or named a key the map does not have.
    Refused(String),
}

impl Miss {
    pub fn message(&self) -> &str {
        match self {
            Miss::NotFound(m) | Miss::Refused(m) => m,
        }
    }
}

/// How a bundle resolves its imports: the client's resolver where there is one, then chisel's
/// own rules; and the files: the map's, then the client's loader's.
pub struct Resolver<'a> {
    pub files: &'a HashMap<String, String>,
    pub hook: Option<crate::Resolve<'a>>,
    pub load: Option<crate::Load<'a>>,
    /// What the loader gave, by key; `None` where it had nothing.
    pub loaded: RefCell<HashMap<String, Option<String>>>,
}

impl<'a> Resolver<'a> {
    pub fn new(files: &'a HashMap<String, String>, hook: Option<crate::Resolve<'a>>, load: Option<crate::Load<'a>>) -> Resolver<'a> {
        Resolver { files, hook, load, loaded: RefCell::new(HashMap::new()) }
    }

    /// Whether `key` is a file of the bundle: the map's, else what the loader gives (asked once).
    pub fn has(&self, key: &str) -> bool {
        if self.files.contains_key(key) {
            return true;
        }
        let Some(load) = self.load else { return false };
        let mut loaded = self.loaded.borrow_mut();
        loaded.entry(key.to_string()).or_insert_with(|| load(key)).is_some()
    }

    /// The text of the file `key`.
    pub fn text(&self, key: &str) -> Option<Cow<'a, str>> {
        if let Some(t) = self.files.get(key) {
            return Some(Cow::Borrowed(t.as_str()));
        }
        self.has(key).then(|| Cow::Owned(self.loaded.borrow()[key].clone().unwrap_or_default()))
    }

    /// Every key of a file of the bundle: the map's and what the loader gave.
    pub fn keys(&self) -> Vec<String> {
        let loaded = self.loaded.borrow();
        self.files.keys().cloned().chain(loaded.iter().filter(|(_, t)| t.is_some()).map(|(k, _)| k.clone())).collect()
    }

    /// The key in the file map of the module `specifier` names in `importer` (a key of the map).
    pub fn resolve(&self, importer: &str, specifier: &str) -> Result<String, Miss> {
        match self.hook.map(|h| h(importer, specifier)) {
            Some(Resolved::File(key)) if self.has(&key) => Ok(key),
            Some(Resolved::File(key)) => Err(Miss::Refused(format!("the resolver named {key} for \"{specifier}\", which is not a file of the bundle"))),
            Some(Resolved::Error(why)) => Err(Miss::Refused(why)),
            Some(Resolved::Default) | None => resolve(&|p| self.has(p), importer, specifier).map_err(|e| Miss::NotFound(e.to_string())),
        }
    }
}

/// Collapse `.`/`..` segments; always returns an absolute `/`-rooted path.
pub fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The directory of a path (`/a/b/c.ts` → `/a/b`).
pub fn dir_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => path[..i].to_string(),
    }
}

fn resolve_base(importer: &str, specifier: &str) -> anyhow::Result<String> {
    if let Some(rest) = specifier.strip_prefix('/') {
        Ok(normalize(&format!("/{rest}")))
    } else if specifier.starts_with("./") || specifier.starts_with("../") {
        Ok(normalize(&format!("{}/{}", dir_of(importer), specifier)))
    } else {
        Err(anyhow::anyhow!(
            "cannot find module \"{specifier}\": a bare specifier (a package's name), which chisel does not resolve (it finds relative and absolute paths in the file map); the client that knows the packages resolves it (`Hooks::resolve`, the request's `resolved`)"
        ))
    }
}

/// Resolve `specifier` (as written in `importer`) to a concrete path that exists in `files`.
///
/// A dotted name isn't necessarily an extension — `./city.scene` resolves to `city.scene.ts`
/// (compound extensions like `.scene.ts` name special editor files) — so the `.ts`/`.js` fallback
/// applies to every specifier. Exact matches still win, and a true asset import (`./hero.png`)
/// keeps missing here (no `hero.png.ts` exists) and falls to the caller's asset handling.
pub fn resolve(files: &dyn Fn(&str) -> bool, importer: &str, specifier: &str) -> anyhow::Result<String> {
    let base = resolve_base(importer, specifier)?;
    for cand in [base.clone(), format!("{base}.ts"), format!("{base}.js"), format!("{base}/index.ts")] {
        if files(&cand) {
            return Ok(cand);
        }
    }
    Err(anyhow::anyhow!("cannot find module \"{specifier}\": no {base}, {base}.ts, {base}.js or {base}/index.ts in the file map"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(normalize("/a/b/../c.ts"), "/a/c.ts");
        assert_eq!(normalize("a/./b.ts"), "/a/b.ts");
    }

    #[test]
    fn dirs() {
        assert_eq!(dir_of("/a/b/c.ts"), "/a/b");
        assert_eq!(dir_of("/main.ts"), "/");
    }

    #[test]
    fn bare_is_error() {
        let exists = |_: &str| true;
        assert!(resolve(&exists, "/main.ts", "react").is_err());
    }

    #[test]
    fn dotted_specifiers_get_the_ts_fallback() {
        // `./city.scene` → `/city.scene.ts` (compound editor extensions)
        let exists = |p: &str| p == "/city.scene.ts";
        assert_eq!(resolve(&exists, "/main.ts", "./city.scene").unwrap(), "/city.scene.ts");
        // an exact match still wins over the fallback
        let both = |p: &str| p == "/city.scene" || p == "/city.scene.ts";
        assert_eq!(resolve(&both, "/main.ts", "./city.scene").unwrap(), "/city.scene");
        // a true asset import stays unresolved (falls to the caller's asset handling)
        let asset_only = |p: &str| p == "/hero.png";
        assert_eq!(resolve(&asset_only, "/main.ts", "./hero.png").unwrap(), "/hero.png");
        assert!(resolve(&asset_only, "/main.ts", "./missing.png").is_err());
    }
}
