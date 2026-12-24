//! Read-only development directory enumeration shared by gRPC and MCP.
#[derive(serde::Serialize, Debug)]
pub struct Directory {
    pub name: String,
    pub path: String,
}

#[derive(serde::Serialize, Debug)]
pub struct Listing {
    pub current: Option<Directory>,
    pub ancestors: Vec<Directory>,
    pub children: Vec<Directory>,
    /// Configured roots that cannot be opened. Only set when listing the roots.
    pub unavailable: Vec<Unavailable>,
}

#[derive(serde::Serialize, Debug)]
pub struct Unavailable {
    pub path: String,
    pub reason: &'static str,
}

pub async fn browse(path: String) -> Result<Listing, &'static str> {
    #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
    if crate::dev::enabled() {
        return tokio::task::spawn_blocking(move || {
            let roots =
                std::env::var_os("WORMATION_PLUGIN_DEV_BROWSE_ROOTS").ok_or(local::SETUP)?;
            local::list(std::env::split_paths(&roots), &path)
        })
        .await
        .map_err(|_| "Directory listing failed")?;
    }
    let _ = path;
    Err("Development plugin links disabled")
}

#[cfg(all(feature = "plugin-dev-links", debug_assertions))]
mod local {
    use super::*;
    use cap_fs_ext::DirExt;
    use cap_std::fs::Dir;
    use std::path::{Component, Path, PathBuf};

    #[cfg(not(windows))]
    pub(super) const SETUP: &str = "Set WORMATION_PLUGIN_DEV_BROWSE_ROOTS to absolute local directories, separated by ':' on one line (/work/a:/work/b), and restart the server.";
    #[cfg(windows)]
    pub(super) const SETUP: &str = r"Set WORMATION_PLUGIN_DEV_BROWSE_ROOTS to absolute local directories, separated by ';' on one line (C:\work\a;D:\work\b), and restart the server.";
    #[cfg(not(windows))]
    const SEPARATOR: &str = "Not found as one directory. Separate several paths with ':'.";
    #[cfg(windows)]
    const SEPARATOR: &str = "Not found as one directory. Separate several paths with ';'.";
    const INVALID: &str = "Not an absolute local directory. Check for extra spaces.";
    const INACCESSIBLE: &str =
        "Cannot be opened. It must exist, be readable by the server and contain no symlinks.";
    const DENIED: &str =
        "Directory unavailable. Choose a configured root or enter a path manually.";
    const LIMIT: usize = 1000;

    fn valid(path: &Path) -> bool {
        let Some(text) = path.to_str() else {
            return false;
        };
        #[cfg(windows)]
        if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
        {
            return false;
        }
        !text.starts_with("//")
            && !text.starts_with("\\\\")
            && path.is_absolute()
            && path.parent().is_some()
            && !path.components().any(|c| c == Component::ParentDir)
    }

    fn entry(path: &Path) -> Result<Directory, &'static str> {
        Ok(Directory {
            name: path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or(DENIED)?
                .to_owned(),
            path: path.to_str().ok_or(DENIED)?.to_owned(),
        })
    }

    fn reason(root: &Path) -> &'static str {
        if !valid(root) {
            INVALID
        } else if root.to_string_lossy().contains([',', ';']) {
            SEPARATOR
        } else {
            INACCESSIBLE
        }
    }

    // Open even the configured path component by component. Never reopen an
    // absolute path after checking its metadata or following a symlink.
    fn open(root: &Path) -> Result<Dir, &'static str> {
        if !valid(root) {
            return Err(SETUP);
        }
        let base = root.ancestors().last().ok_or(SETUP)?;
        let mut dir =
            Dir::open_ambient_dir(base, cap_std::ambient_authority()).map_err(|_| SETUP)?;
        for segment in root.strip_prefix(base).map_err(|_| SETUP)? {
            dir = dir.open_dir_nofollow(segment).map_err(|_| SETUP)?;
        }
        Ok(dir)
    }

    pub(super) fn list(
        configured: impl Iterator<Item = PathBuf>,
        requested: &str,
    ) -> Result<Listing, &'static str> {
        let path = Path::new(requested);
        if !requested.is_empty() && !valid(path) {
            return Err(DENIED);
        }
        let mut roots = Vec::new();
        for root in configured {
            if root.as_os_str().is_empty() || roots.contains(&root) {
                continue;
            }
            if roots.len() == LIMIT {
                return Err("More than 1,000 locations configured.");
            }
            roots.push(root);
        }
        if roots.is_empty() {
            return Err(SETUP);
        }
        let mut listing = if requested.is_empty() {
            locations(&roots)
        } else {
            contents(roots, path)?
        };
        listing
            .children
            .sort_by(|a, b| a.name.cmp(&b.name).then(a.path.cmp(&b.path)));
        Ok(listing)
    }

    // One unusable root must not hide the others.
    fn locations(roots: &[PathBuf]) -> Listing {
        let mut children = Vec::new();
        let mut unavailable = Vec::new();
        for root in roots {
            match open(root).and_then(|_| entry(root)) {
                Ok(directory) => children.push(directory),
                Err(_) => unavailable.push(Unavailable {
                    path: root.to_string_lossy().into_owned(),
                    reason: reason(root),
                }),
            }
        }
        Listing {
            current: None,
            ancestors: Vec::new(),
            children,
            unavailable,
        }
    }

    fn contents(mut roots: Vec<PathBuf>, path: &Path) -> Result<Listing, &'static str> {
        roots.retain(|root| path.starts_with(root));
        // Prefer the most specific usable root.
        roots.sort_by_key(|root| std::cmp::Reverse(root.components().count()));
        let (mut cursor, mut dir) = roots
            .into_iter()
            .find_map(|root| open(&root).ok().map(|dir| (root, dir)))
            .ok_or(DENIED)?;
        let relative = path.strip_prefix(&cursor).map_err(|_| DENIED)?.to_owned();
        let mut ancestors = Vec::new();
        for segment in &relative {
            ancestors.push(entry(&cursor)?);
            dir = dir.open_dir_nofollow(segment).map_err(|_| DENIED)?;
            cursor.push(segment);
        }
        let mut children = Vec::new();
        for (index, item) in dir.entries().map_err(|_| DENIED)?.enumerate() {
            if index == LIMIT {
                return Err("More than 1,000 entries. Enter the directory manually.");
            }
            let item = item.map_err(|_| DENIED)?;
            if item.file_type().map_err(|_| DENIED)?.is_dir() && item.file_name().to_str().is_some()
            {
                children.push(entry(&cursor.join(item.file_name()))?);
            }
        }
        Ok(Listing {
            current: Some(entry(&cursor)?),
            ancestors,
            children,
            unavailable: Vec::new(),
        })
    }

    #[test]
    fn confined_listing() {
        use std::fs;
        let tmp = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(wormation_db::Uuid::new_v4().to_string());
        let a = tmp.join("Alpha");
        let b = tmp.join("Beta");
        let nested = a.join("Ünicode space");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("regular"), "").unwrap();
        let browse = |p: &Path| list([b.clone(), a.clone()].into_iter(), p.to_str().unwrap());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&tmp, a.join("escape")).unwrap();
            assert!(browse(&a.join("escape")).is_err());
        }
        assert_eq!(browse(Path::new("")).unwrap().children[0].name, "Alpha");
        assert_eq!(browse(&a).unwrap().children.len(), 1);
        let empty = browse(&nested).unwrap();
        assert!(empty.children.is_empty());
        assert_eq!(empty.ancestors[0].name, "Alpha");
        for bad in [
            &tmp,
            &a.join("../Beta"),
            Path::new("//host/share"),
            &a.join("regular"),
        ] {
            assert!(browse(bad).is_err());
        }
        for i in 0..=LIMIT {
            fs::write(b.join(i.to_string()), "").unwrap();
        }
        assert!(browse(&b).unwrap_err().contains("1,000"));
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn several_roots() {
        use std::fs;
        let tmp = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(wormation_db::Uuid::new_v4().to_string());
        let a = tmp.join("a/_plugins");
        let b = tmp.join("b/_plugins");
        let nested = a.join("nested");
        fs::create_dir_all(nested.join("inner")).unwrap();
        fs::create_dir_all(b.join("only-b")).unwrap();
        let missing = tmp.join("missing");
        let browse = |roots: &[&Path], path: &Path| {
            list(
                std::env::split_paths(&std::env::join_paths(roots).unwrap()),
                path.to_str().unwrap(),
            )
        };
        let paths = |found: &[Directory]| -> Vec<PathBuf> {
            found.iter().map(|d| PathBuf::from(&d.path)).collect()
        };
        let top = Path::new("");

        // Same folder name, empty entries and a repeated path.
        let listing = browse(&[&b, top, &a, &b, top], top).unwrap();
        assert_eq!(paths(&listing.children), [a.clone(), b.clone()]);
        assert!(listing.children.iter().all(|d| d.name == "_plugins"));
        assert!(listing.unavailable.is_empty());
        assert_eq!(
            paths(&browse(&[&a, &b], &b).unwrap().children),
            [b.join("only-b")]
        );

        // Unusable roots are reported and do not block the others.
        let relative = Path::new("relative");
        let comma = PathBuf::from(format!("{},{}", a.display(), b.display()));
        let roots = [missing.as_path(), relative, &comma, &a];
        let listing = browse(&roots, top).unwrap();
        assert_eq!(paths(&listing.children), std::slice::from_ref(&a));
        let reported: Vec<_> = listing
            .unavailable
            .iter()
            .map(|u| (Path::new(&u.path), u.reason))
            .collect();
        assert_eq!(
            reported,
            [
                (missing.as_path(), INACCESSIBLE),
                (relative, INVALID),
                (comma.as_path(), SEPARATOR)
            ]
        );
        assert_eq!(browse(&roots, &a).unwrap().children[0].name, "nested");
        assert_eq!(browse(&roots, &b).unwrap_err(), DENIED);
        let none = browse(&[&missing], top).unwrap();
        assert!(none.children.is_empty() && none.unavailable.len() == 1);
        assert_eq!(browse(&[top], top).unwrap_err(), SETUP);

        // The most specific usable root starts the breadcrumbs.
        let inner = nested.join("inner");
        assert_eq!(
            paths(&browse(&[&a, &nested], &inner).unwrap().ancestors),
            std::slice::from_ref(&nested)
        );
        let gone = nested.join("gone");
        assert_eq!(browse(&[&gone, &a], &gone).unwrap_err(), DENIED);

        #[cfg(unix)]
        {
            let link = tmp.join("link");
            std::os::unix::fs::symlink(&a, &link).unwrap();
            let listing = browse(&[&link, &b], top).unwrap();
            assert_eq!(paths(&listing.children), std::slice::from_ref(&b));
            assert_eq!(listing.unavailable[0].reason, INACCESSIBLE);
            assert!(browse(&[&link, &b], &link).is_err());
        }
        fs::remove_dir_all(tmp).unwrap();
    }
}
