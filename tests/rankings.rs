use std::{
    fs::{self, File},
    os::unix::fs::{MetadataExt, symlink},
    path::Path,
    process::Command,
    time::{Duration, UNIX_EPOCH},
};
use tempfile::tempdir;

fn rows(root: &Path, args: &[&str]) -> Vec<(u64, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_rdu"))
        .arg(root)
        .arg("-n")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .skip(1)
        .map(|line| {
            let cells: Vec<_> = line.split('\t').collect();
            assert_eq!(cells.len(), 4);
            (cells[0].parse().unwrap(), cells[3].to_owned())
        })
        .collect()
}

fn stamp(path: &Path, t: u64) {
    File::open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(t))
        .unwrap();
}

#[test]
fn newest_views_use_own_birth_time_even_after_edits() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("old")).unwrap();
    fs::write(root.join("old/huge"), vec![0; 40_000]).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    fs::create_dir(root.join("new")).unwrap();
    fs::write(root.join("new/medium"), vec![0; 16_000]).unwrap();
    fs::write(root.join("old/newest-tiny"), [1]).unwrap();
    // Future mtimes make the older file and its directory look freshest by mtime.
    stamp(&root.join("old/huge"), 2_200_000_000);
    stamp(&root.join("old"), 2_200_000_000);
    let ranked = |view| rows(root, &["-a", "--view", view, "--min-size", "16KB"]);
    assert_eq!(
        ranked("biggest"),
        [
            (40_000, "old/huge".into()),
            (16_000, "new/medium".into()),
            (1, "old/newest-tiny".into())
        ]
    );
    if fs::metadata(root.join("new/medium"))
        .unwrap()
        .created()
        .is_ok()
    {
        assert_eq!(
            ranked("recent-files"),
            [(16_000, "new/medium".into()), (40_000, "old/huge".into())]
        );
        let dirs: Vec<_> = ranked("recent-folders")
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        assert_eq!(dirs, ["new", "old"]);
    } else {
        assert!(ranked("recent-files").is_empty());
        assert!(ranked("recent-folders").is_empty());
    }
    assert!(rows(root, &["--view", "recent-files", "--min-size", "1TiB"]).is_empty());
}

#[test]
fn disk_usage_counts_hard_links_once_and_never_descends_through_symlinks() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("sub");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("data"), vec![1u8; 32_768]).unwrap();
    fs::hard_link(dir.join("data"), dir.join("data2")).unwrap();
    File::create(dir.join("sparse"))
        .unwrap()
        .set_len(8 << 20)
        .unwrap();
    symlink(root, dir.join("back")).unwrap();
    let blocks = |p: &Path| fs::symlink_metadata(p).unwrap().blocks() * 512;
    let expected = blocks(&dir)
        + blocks(&dir.join("data"))
        + blocks(&dir.join("sparse"))
        + blocks(&dir.join("back"));
    assert_eq!(rows(root, &[]), [(expected, "sub".into())]);
    assert_eq!(rows(root, &["--view", "biggest"]).len(), 2);
    assert_eq!(
        rows(root, &["-a", "--view", "biggest"])[0],
        (8 << 20, "sub/sparse".into())
    );
}

#[test]
fn invalid_threshold_fails_and_control_characters_stay_in_one_row() {
    let temp = tempdir().unwrap();
    fs::write(temp.path().join("line\nbreak"), []).unwrap();
    assert_eq!(rows(temp.path(), &["-a"])[0].1, "line\\nbreak");
    for size in ["1MBx", "18446744073709551615TiB"] {
        let result = Command::new(env!("CARGO_BIN_EXE_rdu"))
            .arg(temp.path())
            .args(["--min-size", size])
            .output()
            .unwrap();
        assert!(!result.status.success());
    }
}
