use crate::scan::{Id, Kind, Snapshot};
use clap::ValueEnum;
use std::{cmp::Reverse, path::Path, rc::Rc};

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum View {
    Browse,
    Biggest,
    RecentFiles,
    RecentFolders,
}

impl View {
    pub const ALL: [Self; 4] = [
        Self::Browse,
        Self::Biggest,
        Self::RecentFiles,
        Self::RecentFolders,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Browse => "Browse",
            Self::Biggest => "Biggest files",
            Self::RecentFiles => "Newest big files",
            Self::RecentFolders => "Newest big folders",
        }
    }
    pub fn is_recent(self) -> bool {
        matches!(self, Self::RecentFiles | Self::RecentFolders)
    }
}

pub struct Browser {
    pub scan: Snapshot,
    pub view: View,
    pub directory: Id,
    pub minimum: u64,
    pub rows: Rc<[Id]>,
    cached: [Option<Rc<[Id]>>; 4],
    pub selected: usize,
}

impl Browser {
    pub fn new(scan: Snapshot, minimum: u64, view: View) -> Self {
        let mut app = Self {
            scan,
            minimum,
            view,
            directory: 0,
            rows: Rc::from([]),
            cached: Default::default(),
            selected: 0,
        };
        app.rebuild();
        app
    }
    pub fn rebuild(&mut self) {
        let nodes = &self.scan.nodes;
        let rows = self.cached[self.view as usize].get_or_insert_with(|| {
            let mut ids = match self.view {
                View::Browse => nodes[self.directory].children.clone(),
                View::Biggest => self.scan.files.clone(),
                View::RecentFiles | View::RecentFolders => {
                    let candidates = if self.view == View::RecentFiles {
                        &self.scan.files
                    } else {
                        &self.scan.dirs
                    };
                    candidates
                        .iter()
                        .copied()
                        .filter(|&id| {
                            nodes[id].created.is_some() && nodes[id].bytes >= self.minimum
                        })
                        .collect()
                }
            };
            if self.view.is_recent() {
                ids.sort_unstable_by_key(|&id| {
                    (Reverse(nodes[id].created), Reverse(nodes[id].bytes), id)
                });
            } else {
                ids.sort_unstable_by_key(|&id| (Reverse(nodes[id].bytes), id));
            }
            ids.into()
        });
        self.rows = Rc::clone(rows);
        self.selected = 0;
    }

    pub fn set_minimum(&mut self, minimum: u64) {
        self.minimum = minimum;
        self.cached[View::RecentFiles as usize] = None;
        self.cached[View::RecentFolders as usize] = None;
        self.rebuild();
    }

    pub fn detach_file(&mut self, id: Id) {
        let selected = self.selected;
        self.scan.detach_file(id);
        self.cached = Default::default();
        self.rebuild();
        self.selected = selected.min(self.rows.len().saturating_sub(1));
    }

    pub fn refreshed(&self, scan: Snapshot) -> Self {
        let mut next = Self::new(scan, self.minimum, self.view);
        let relative = self.scan.relative(self.directory);
        let mut dir = 0;
        for name in Path::components(&relative) {
            let Some(&id) = next.scan.nodes[dir].children.iter().find(|&&id| {
                let n = &next.scan.nodes[id];
                n.kind == Kind::Directory && n.name == name.as_os_str()
            }) else {
                break;
            };
            dir = id;
        }
        if self.view == View::Browse {
            next.browse(dir, None);
        } else {
            next.directory = dir;
        }
        next.selected = self.selected.min(next.rows.len().saturating_sub(1));
        next
    }
    pub fn switch(&mut self, view: View) {
        self.view = view;
        self.rebuild();
    }
    pub fn cycle(&mut self, delta: isize) {
        self.switch(View::ALL[(self.view as isize + delta).rem_euclid(4) as usize]);
    }
    fn browse(&mut self, directory: Id, focus: Option<Id>) {
        self.cached[View::Browse as usize] = None;
        self.directory = directory;
        self.switch(View::Browse);
        if let Some(focus) = focus {
            self.selected = self.rows.iter().position(|&id| id == focus).unwrap_or(0);
        }
    }
    pub fn open(&mut self) {
        if let Some(&id) = self.rows.get(self.selected) {
            if self.scan.nodes[id].kind == Kind::Directory {
                self.browse(id, None);
            } else if self.view != View::Browse {
                self.browse(self.scan.nodes[id].parent.unwrap(), Some(id));
            }
        }
    }
    pub fn up(&mut self) {
        if self.view != View::Browse {
            self.switch(View::Browse);
        } else if let Some(parent) = self.scan.nodes[self.directory].parent {
            self.browse(parent, Some(self.directory));
        }
    }
    pub fn move_by(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.rows.len().saturating_sub(1));
    }
}

pub fn parse_size(input: &str) -> Result<u64, String> {
    let input = input.trim();
    let i = input
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(input.len());
    let num: u64 = input[..i]
        .parse()
        .map_err(|_| "enter a whole number and unit, e.g. 100MiB")?;
    let unit: u64 = match input[i..].trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "kib" => 1 << 10,
        "mib" => 1 << 20,
        "gib" => 1 << 30,
        "tib" => 1 << 40,
        "kb" => 1_000,
        "mb" => 1_000_000,
        "gb" => 1_000_000_000,
        "tb" => 1_000_000_000_000,
        _ => return Err("use B, KiB, MiB, GiB, TiB or their decimal equivalents".into()),
    };
    num.checked_mul(unit)
        .ok_or_else(|| "size is too large".into())
}

pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if value < 1024. || unit == "EiB" {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.;
    }
    unreachable!()
}

pub fn safe_label(s: &str) -> String {
    let mut label = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            label.extend(c.escape_default());
        } else {
            label.push(c);
        }
    }
    label
}
