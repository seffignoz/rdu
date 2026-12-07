use rayon::prelude::*;
use std::{
    collections::{HashSet, VecDeque},
    ffi::OsString,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

#[cfg(target_os = "macos")]
mod darwin;

pub type Id = usize;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    Link,
    Other,
}

pub struct Node {
    pub name: OsString,
    pub parent: Option<Id>,
    pub kind: Kind,
    pub bytes: u64,
    pub created: Option<SystemTime>,
    pub children: Vec<Id>,
    pub incomplete: bool,
    pub duplicate: bool,
    pub identity: (u64, u64),
}

impl Node {
    fn new(name: OsString, parent: Option<Id>, meta: &fs::Metadata, apparent: bool) -> Self {
        let kind = if meta.is_dir() {
            Kind::Directory
        } else if meta.is_file() {
            Kind::File
        } else if meta.is_symlink() {
            Kind::Link
        } else {
            Kind::Other
        };
        Self {
            name,
            parent,
            kind,
            bytes: if apparent {
                meta.len()
            } else {
                meta.blocks().saturating_mul(512)
            },
            created: meta.created().ok(),
            identity: (meta.dev(), meta.ino()),
            children: Vec::new(),
            incomplete: false,
            duplicate: false,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Options {
    pub apparent: bool,
    pub cross: bool,
}

pub struct Snapshot {
    pub root: PathBuf,
    pub nodes: Vec<Node>,
    pub files: Vec<Id>,
    pub dirs: Vec<Id>,
    pub removed: usize,
    pub errors: usize,
    pub first_error: Option<String>,
    pub skipped_mounts: usize,
}

#[derive(Default)]
struct Listing {
    entries: Vec<(Node, bool)>,
    errors: usize,
    first_error: Option<String>,
}

impl Listing {
    fn error(&mut self, path: &Path, error: io::Error) {
        self.errors += 1;
        self.first_error
            .get_or_insert_with(|| format!("{}: {error}", path.display()));
    }
}

fn list_portable(path: &Path, apparent: bool) -> Listing {
    let mut result = Listing {
        entries: Vec::new(),
        errors: 0,
        first_error: None,
    };
    match fs::read_dir(path) {
        Err(e) => result.error(path, e),
        Ok(iter) => {
            for item in iter {
                match item {
                    Err(e) => result.error(path, e),
                    Ok(entry) => match entry.metadata() {
                        Ok(meta) => {
                            result.entries.push((
                                Node::new(entry.file_name(), None, &meta, apparent),
                                meta.nlink() > 1,
                            ));
                        }
                        Err(e) => result.error(&entry.path(), e),
                    },
                }
            }
        }
    }
    result
}

fn list(path: &Path, apparent: bool, progress: &AtomicUsize) -> Listing {
    #[cfg(target_os = "macos")]
    let mut result = darwin::list(path, apparent).unwrap_or_else(|_| list_portable(path, apparent));
    #[cfg(not(target_os = "macos"))]
    let mut result = list_portable(path, apparent);
    progress.fetch_add(result.entries.len(), Ordering::Relaxed);
    result
        .entries
        .sort_unstable_by(|a, b| a.0.name.cmp(&b.0.name));
    result
}

impl Snapshot {
    pub fn read(root: PathBuf, options: Options, progress: &AtomicUsize) -> io::Result<Self> {
        let meta = fs::metadata(&root)?;
        if !meta.is_dir() {
            return Err(io::Error::other("scan path must be a directory"));
        }
        let device = meta.dev();
        let mut seen_dirs = HashSet::from([(device, meta.ino())]);
        let mut seen_links = HashSet::new();
        let mut scan = Self {
            nodes: vec![Node::new(
                root.as_os_str().into(),
                None,
                &meta,
                options.apparent,
            )],
            root: root.clone(),
            files: vec![],
            dirs: vec![],
            removed: 0,
            errors: 0,
            first_error: None,
            skipped_mounts: 0,
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(std::thread::available_parallelism().map_or(1, |n| n.get().min(32)))
            .build()
            .map_err(io::Error::other)?;
        let mut dirs = VecDeque::from([(0, root)]);
        while !dirs.is_empty() {
            let batch: Vec<_> = dirs.drain(..dirs.len().min(512)).collect();
            let listings: Vec<_> = pool.install(|| {
                batch
                    .par_iter()
                    .map(|(_, p)| list(p, options.apparent, progress))
                    .collect()
            });
            for ((parent, path), listing) in batch.into_iter().zip(listings) {
                if listing.errors > 0 {
                    scan.errors += listing.errors;
                    if scan.first_error.is_none() {
                        scan.first_error = listing.first_error;
                    }
                    scan.nodes[parent].incomplete = true;
                }
                for (mut node, linked) in listing.entries {
                    let identity = node.identity;
                    if !options.cross && identity.0 != device {
                        scan.skipped_mounts += 1;
                        continue;
                    }
                    node.parent = Some(parent);
                    let id = scan.nodes.len();
                    if node.kind == Kind::Directory {
                        node.duplicate = !seen_dirs.insert(identity);
                        if !node.duplicate {
                            dirs.push_back((id, path.join(&node.name)));
                            scan.dirs.push(id);
                        }
                    } else {
                        node.duplicate = linked && !seen_links.insert(identity);
                        if node.kind == Kind::File && !node.duplicate {
                            scan.files.push(id);
                        }
                    }
                    if node.duplicate {
                        node.bytes = 0;
                    }
                    scan.nodes.push(node);
                    scan.nodes[parent].children.push(id);
                }
            }
        }
        // Parents are inserted before children. One reverse pass totals every subtree.
        for id in (1..scan.nodes.len()).rev() {
            let node = &scan.nodes[id];
            let (bytes, partial) = (node.bytes, node.incomplete);
            let parent = node.parent.unwrap();
            let parent = &mut scan.nodes[parent];
            parent.bytes = parent.bytes.saturating_add(bytes);
            parent.incomplete |= partial;
        }
        Ok(scan)
    }

    pub fn detach_file(&mut self, id: Id) {
        let node = &mut self.nodes[id];
        let bytes = node.bytes;
        let identity = node.identity;
        let counted = !node.duplicate;
        let parent = node.parent.take().expect("a selected file has a parent");
        self.nodes[parent].children.retain(|&child| child != id);
        self.files.retain(|&file| file != id);
        let mut ancestor = Some(parent);
        while let Some(dir) = ancestor {
            self.nodes[dir].bytes = self.nodes[dir].bytes.saturating_sub(bytes);
            ancestor = self.nodes[dir].parent;
        }
        // If this path owned the disk usage, transfer it to a remaining hard link.
        if counted
            && let Some(other) = self
                .nodes
                .iter()
                .position(|n| n.parent.is_some() && n.duplicate && n.identity == identity)
        {
            self.nodes[other].duplicate = false;
            self.files.push(other);
            let mut ancestor = Some(other);
            while let Some(dir) = ancestor {
                self.nodes[dir].bytes = self.nodes[dir].bytes.saturating_add(bytes);
                ancestor = self.nodes[dir].parent;
            }
        }
        self.removed += 1;
    }

    pub fn relative(&self, mut id: Id) -> PathBuf {
        let mut parts = Vec::new();
        while let Some(parent) = self.nodes[id].parent {
            parts.push(&self.nodes[id].name);
            id = parent;
        }
        parts.into_iter().rev().collect()
    }
}
