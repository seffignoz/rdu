// Darwin packs getattrlistbulk records on four-byte boundaries, in attribute-bit order.
// See getattrlistbulk(2). PACK_INVAL_ATTRS keeps offsets fixed even for absent fields.
use super::{Kind, Listing, Node};
use std::{
    ffi::{CStr, OsStr},
    fs::{self, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

const ATTR_CMN_ERROR: u32 = 0x20000000;
const COMMON: u32 = libc::ATTR_CMN_RETURNED_ATTRS
    | ATTR_CMN_ERROR
    | libc::ATTR_CMN_NAME
    | libc::ATTR_CMN_DEVID
    | libc::ATTR_CMN_OBJTYPE
    | libc::ATTR_CMN_CRTIME
    | libc::ATTR_CMN_FILEID;

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct Common {
    length: u32,
    returned: [u32; 5],
    error: u32,
    name_offset: i32,
    name_length: u32,
    device: u32,
    object_type: u32,
    birth_seconds: i64,
    birth_nanos: i64,
    inode: u64,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct FileFields {
    links: u32,
    size: i64,
}

fn invalid() -> io::Error {
    io::Error::other("invalid bulk attribute record")
}

fn entry(
    record: &[u8],
    path: &Path,
    apparent: bool,
    file_attrs: u32,
    listing: &mut Listing,
) -> io::Result<()> {
    if record.len() < size_of::<Common>() {
        return Err(invalid());
    }
    // Both record types contain only integers, and the length is checked before each read.
    let h = unsafe { record.as_ptr().cast::<Common>().read_unaligned() };
    if h.returned[0] & libc::ATTR_CMN_NAME == 0 {
        return Err(invalid());
    }
    let start = std::mem::offset_of!(Common, name_offset)
        .checked_add_signed(h.name_offset as isize)
        .ok_or_else(invalid)?;
    let end = start
        .checked_add(h.name_length as usize)
        .ok_or_else(invalid)?;
    let name = CStr::from_bytes_with_nul(record.get(start..end).ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    let name = OsStr::from_bytes(name.to_bytes());
    if h.error != 0 {
        listing.error(
            &path.join(name),
            io::Error::from_raw_os_error(h.error as i32),
        );
        return Ok(());
    }
    const VREG: u32 = 1;
    let required = COMMON & !(ATTR_CMN_ERROR | libc::ATTR_CMN_RETURNED_ATTRS);
    if h.object_type == VREG
        && h.returned[0] & required == required
        && h.returned[3] & file_attrs == file_attrs
    {
        let data = &record[size_of::<Common>()..];
        if data.len() < size_of::<FileFields>() {
            return Err(invalid());
        }
        let file = unsafe { data.as_ptr().cast::<FileFields>().read_unaligned() };
        if !(0..1_000_000_000).contains(&{ h.birth_nanos }) || file.size < 0 {
            return Err(invalid());
        }
        let seconds = Duration::from_secs(h.birth_seconds.unsigned_abs());
        let created = if h.birth_seconds < 0 {
            UNIX_EPOCH.checked_sub(seconds)
        } else {
            UNIX_EPOCH.checked_add(seconds)
        }
        .and_then(|t| t.checked_add(Duration::from_nanos(h.birth_nanos as u64)));
        listing.entries.push((
            Node {
                name: name.to_owned(),
                kind: Kind::File,
                parent: None,
                bytes: file.size as u64,
                created,
                identity: (u64::from(h.device), h.inode),
                children: Vec::new(),
                incomplete: false,
                duplicate: false,
            },
            file.links > 1,
        ));
    } else {
        // Bulk directory attributes describe the underlying mount point or firmlink.
        // lstat sees the mounted directory and supplies its actual identity and usage.
        let full = path.join(name);
        match fs::symlink_metadata(&full) {
            Ok(meta) => listing.entries.push((
                Node::new(name.to_owned(), None, &meta, apparent),
                meta.nlink() > 1,
            )),
            Err(e) => listing.error(&full, e),
        }
    }
    Ok(())
}

pub(super) fn list(path: &Path, apparent: bool) -> io::Result<Listing> {
    let fd = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    let file_attrs = libc::ATTR_FILE_LINKCOUNT
        | if apparent {
            libc::ATTR_FILE_DATALENGTH
        } else {
            libc::ATTR_FILE_ALLOCSIZE
        };
    let mut request = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: COMMON,
        volattr: 0,
        dirattr: 0,
        fileattr: file_attrs,
        forkattr: 0,
    };
    let mut buf = [0u8; 32768];
    let mut listing = Listing::default();
    loop {
        // fd, request and the writable buffer live through the syscall.
        let count = unsafe {
            libc::getattrlistbulk(
                fd.as_raw_fd(),
                (&raw mut request).cast(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                libc::FSOPT_PACK_INVAL_ATTRS.into(),
            )
        };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        if count == 0 {
            return Ok(listing);
        }
        let mut batch = &buf[..];
        for _ in 0..count {
            let len =
                u32::from_ne_bytes(batch.first_chunk().copied().ok_or_else(invalid)?) as usize;
            let (record, rest) = batch.split_at_checked(len).ok_or_else(invalid)?;
            entry(record, path, apparent, file_attrs, &mut listing)?;
            batch = rest;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bulk_matches_lstat_across_batches() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for i in 0..430 {
            fs::write(root.join(format!("entry-{i}")), [7; 53]).unwrap();
        }
        fs::create_dir(root.join("sub")).unwrap();
        std::os::unix::fs::symlink("sub", root.join("link")).unwrap();
        fs::hard_link(root.join("entry-0"), root.join("hard")).unwrap();
        for apparent in [false, true] {
            let listing = list(root, apparent).unwrap();
            assert_eq!(listing.entries.len(), 433);
            assert_eq!(listing.errors, 0);
            for (node, linked) in listing.entries {
                let m = fs::symlink_metadata(root.join(&node.name)).unwrap();
                assert_eq!(
                    node.bytes,
                    if apparent { m.len() } else { m.blocks() * 512 }
                );
                assert_eq!(node.created, m.created().ok());
                assert_eq!(node.identity, (m.dev(), m.ino()));
                assert_eq!(linked, m.nlink() > 1);
            }
        }
    }
}
