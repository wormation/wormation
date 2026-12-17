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

    pub(super) const SETUP: &str = "Configure WORMATION_PLUGIN_DEV_BROWSE_ROOTS with absolute local directories (no symlinks), or enter a path manually.";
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
        roots: impl Iterator<Item = PathBuf>,
        requested: &str,
    ) -> Result<Listing, &'static str> {
        let path = Path::new(requested);
        if !requested.is_empty() && !valid(path) {
            return Err(DENIED);
        }
        let mut children = Vec::new();
        let mut ancestors = Vec::new();
        let mut chosen = None;
        for root in roots {
            if children.len() >= LIMIT {
                return Err(SETUP);
            }
            let dir = open(&root)?;
            children.push(entry(&root)?);
            if path.starts_with(&root)
                && chosen
                    .as_ref()
                    .is_none_or(|(prior, _): &(PathBuf, Dir)| root.starts_with(prior))
            {
                chosen = Some((root, dir));
            }
        }
        if children.is_empty() {
            return Err(SETUP);
        }
        let mut current = None;
        if !requested.is_empty() {
            let (mut cursor, mut dir) = chosen.ok_or(DENIED)?;
            let relative = path.strip_prefix(&cursor).map_err(|_| DENIED)?.to_owned();
            for segment in &relative {
                ancestors.push(entry(&cursor)?);
                dir = dir.open_dir_nofollow(segment).map_err(|_| DENIED)?;
                cursor.push(segment);
            }
            current = Some(entry(&cursor)?);
            children.clear();
            for (index, item) in dir.entries().map_err(|_| DENIED)?.enumerate() {
                if index == LIMIT {
                    return Err("More than 1,000 entries. Enter the directory manually.");
                }
                let item = item.map_err(|_| DENIED)?;
                if item.file_type().map_err(|_| DENIED)?.is_dir()
                    && item.file_name().to_str().is_some()
                {
                    children.push(entry(&cursor.join(item.file_name()))?);
                }
            }
        }
        children.sort_by(|a, b| a.name.cmp(&b.name).then(a.path.cmp(&b.path)));
        Ok(Listing {
            current,
            ancestors,
            children,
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
}
