use crate::scan::{Id, Kind, Snapshot};
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone)]
pub struct TrashTarget {
    pub id: Id,
    pub path: PathBuf,
    identity: (u64, u64),
    created: Option<SystemTime>,
}

impl TrashTarget {
    pub fn selected(scan: &Snapshot, id: Id) -> Option<Self> {
        let n = &scan.nodes[id];
        (n.kind == Kind::File).then(|| Self {
            id,
            path: scan.root.join(scan.relative(id)),
            identity: n.identity,
            created: n.created,
        })
    }

    pub fn move_to_trash(&self) -> io::Result<()> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("Missing parent directory"))?;
        let meta = fs::symlink_metadata(&self.path)?;
        if parent.canonicalize()? != parent
            || !meta.is_file()
            || (meta.dev(), meta.ino()) != self.identity
            || self.created.is_some() && self.created != meta.created().ok()
        {
            return Err(io::Error::other(
                "Selected file changed since the scan. Refresh with r.",
            ));
        }
        system_trash(&self.path)
    }
}

#[cfg(target_os = "macos")]
fn system_trash(path: &Path) -> io::Result<()> {
    use objc2_foundation::{NSFileManager, NSURL};
    let url = NSURL::from_file_path(path).ok_or_else(|| io::Error::other("Invalid file URL"))?;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(not(target_os = "macos"))]
fn system_trash(path: &Path) -> io::Result<()> {
    trash::delete(path).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Options;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn replacement_is_preserved_and_remaining_alias_inherits_disk_usage() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::write(root.join("a"), [0; 40]).unwrap();
        fs::hard_link(root.join("a"), root.join("b")).unwrap();
        let mut scan = Snapshot::read(
            root.clone(),
            Options {
                apparent: true,
                cross: false,
            },
            &AtomicUsize::new(0),
        )
        .unwrap();
        let id = scan.files[0];
        let original_total = scan.nodes[0].bytes;
        let target = TrashTarget::selected(&scan, id).unwrap();
        fs::rename(&target.path, root.join("moved")).unwrap();
        fs::write(&target.path, b"replacement").unwrap();
        assert!(target.move_to_trash().is_err());
        assert_eq!(fs::read(&target.path).unwrap(), b"replacement");
        scan.detach_file(id);
        assert_eq!(scan.files.len(), 1);
        assert_ne!(scan.files[0], id);
        assert_eq!(scan.nodes[scan.files[0]].bytes, 40);
        assert_eq!(scan.nodes[0].bytes, original_total);
        assert!(TrashTarget::selected(&scan, 0).is_none());
    }
}
