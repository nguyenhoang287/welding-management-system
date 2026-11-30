use std::path::{Component, Path, PathBuf};

/// Windows absolute paths have a drive/UNC prefix. A drive-relative path such as
/// `C:backup` is intentionally not accepted: its target depends on process state.
pub fn is_absolute_path(path: &Path) -> bool {
    let mut components = path.components();
    match components.next() {
        Some(Component::Prefix(_)) => matches!(components.next(), Some(Component::RootDir)),
        Some(Component::RootDir) => true,
        _ => false,
    }
}

pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

pub fn is_within(path: &Path, root: &Path) -> bool {
    let path = lexical_normalize(path);
    let root = lexical_normalize(root);
    path == root || path.starts_with(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_relative_path_is_not_absolute() {
        assert!(!is_absolute_path(Path::new(r"C:backup")));
        assert!(is_absolute_path(Path::new(r"C:\backup")));
        assert!(is_absolute_path(Path::new(r"\\server\share\backup")));
    }

    #[test]
    fn traversal_and_a_similarly_named_sibling_are_outside_the_root() {
        let root = Path::new(r"C:\WMS\backups");
        assert!(is_within(Path::new(r"C:\WMS\backups\2026\x.dump"), root));
        assert!(!is_within(Path::new(r"C:\WMS\backups-old\x.dump"), root));
        assert!(!is_within(
            Path::new(r"C:\WMS\backups\..\outside\x.dump"),
            root
        ));
    }
}
