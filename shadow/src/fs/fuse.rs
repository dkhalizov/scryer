//! Linux FUSE adapter: kernel requests by node id become `Tree` calls by vpath.
//! A node id is the inode `Tree` shows (`Attr.ino`), except the root, which the
//! kernel calls 1 (the two numbers swap). A node id can have several names (hard
//! links); a request uses the first known name that still shows that inode.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use fuser::{
    BackgroundSession, Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags,
    Generation, INodeNo, InitFlags, KernelConfig, LockOwner, MountOption, OpenFlags, Owner,
    RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry,
    ReplyOpen, ReplyStatfs, ReplyWrite, Request, SessionACL, TimeOrNow, WriteFlags,
};
use libc::{EBADF, EINVAL, ENOENT, O_ACCMODE, O_RDONLY, O_TRUNC};

use tokio::sync::oneshot;

use super::tree::{Attr, Kind, SetAttr, Tree};

/// Downloads change under the mount and `nlink` moves on link and unlink, so the
/// kernel caches nothing.
// ponytail: a lookup per path component on every access; a longer TTL for the
// pinned library if Scryer's scans get slow.
const TTL: Duration = Duration::ZERO;

type R<T> = Result<T, i32>;

/// Mounts `tree` at `at` (fsname `shadowfs`, allow_other, default_permissions);
/// `statfs` reports `statfs_path`'s numbers (the downloads lower). Unmounts when
/// the session is dropped or `umount_and_join` is called. The receiver resolves
/// when the session ends for any reason (outside unmount, a handler panic).
pub fn mount(
    tree: Tree,
    statfs_path: PathBuf,
    at: &Path,
) -> io::Result<(BackgroundSession, oneshot::Receiver<()>)> {
    // A sidecar killed without unmounting leaves a dead mount here (ENOTCONN) that
    // outlives the container restart; detach it, or this mount fails.
    if std::fs::metadata(at).err().and_then(|e| e.raw_os_error()) == Some(libc::ENOTCONN) {
        let c = CString::new(at.as_os_str().as_bytes())?;
        if unsafe { libc::umount2(c.as_ptr(), libc::MNT_DETACH) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let (alive, ended) = oneshot::channel();
    let root_ino = tree.lookup("/").expect("the root is synthetic").ino;
    let mut cfg = Config::default();
    // nosuid, nodev, noexec: nothing on the mount is run (Scryer runs its tools and
    // scripts from its image and /config) or is a device.
    cfg.mount_options = vec![
        MountOption::FSName("shadowfs".into()),
        MountOption::DefaultPermissions,
        MountOption::NoSuid,
        MountOption::NoDev,
        MountOption::NoExec,
    ];
    // allow_other: Scryer runs as another user than this root sidecar.
    cfg.acl = SessionACL::All;
    let fs = ShadowFs {
        _alive: alive,
        inner: Mutex::new(Inner {
            tree,
            root_ino,
            names: HashMap::new(),
            files: HashMap::new(),
            dirs: HashMap::new(),
            next_fh: 1,
            statfs_path,
        }),
    };
    // ponytail: one worker thread, every request in turn; more threads need reads
    // outside the lock.
    Ok((fuser::spawn_mount(fs, at, &cfg)?, ended))
}

struct ShadowFs {
    /// Dropped with the filesystem, when the session thread ends.
    _alive: oneshot::Sender<()>,
    inner: Mutex<Inner>,
}

struct Inner {
    tree: Tree,
    root_ino: u64,
    /// Names seen per node id. Stale names are dropped when found.
    // ponytail: never shrinks on forget; fine for a library of tens of thousands.
    names: HashMap<u64, BTreeSet<String>>,
    /// Open files: node id and the lower or scratch file behind it.
    files: HashMap<u64, (u64, File)>,
    /// Directory listings snapshotted at opendir.
    dirs: HashMap<u64, Vec<(String, u64, FileType)>>,
    next_fh: u64,
    statfs_path: PathBuf,
}

impl ShadowFs {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Inner {
    /// Node id for a shown inode, and back (the root swaps with 1).
    fn swap(&self, n: u64) -> u64 {
        match n {
            1 => self.root_ino,
            n if n == self.root_ino => 1,
            n => n,
        }
    }

    fn path(&mut self, nid: INodeNo) -> R<String> {
        let nid = nid.0;
        if nid == 1 {
            return Ok("/".into());
        }
        let names = self.names.get(&nid).ok_or(ENOENT)?.clone();
        for n in names {
            match self.tree.lookup(&n) {
                Some(a) if self.swap(a.ino) == nid => return Ok(n),
                _ => {
                    if let Some(s) = self.names.get_mut(&nid) {
                        s.remove(&n);
                    }
                }
            }
        }
        Err(ENOENT)
    }

    fn child(&mut self, parent: INodeNo, name: &OsStr) -> R<String> {
        let p = self.path(parent)?;
        let name = name.to_str().ok_or(EINVAL)?;
        Ok(if p == "/" {
            format!("/{name}")
        } else {
            format!("{p}/{name}")
        })
    }

    /// Records `p` as a name of `a`'s node and returns the kernel's view of `a`.
    fn entry(&mut self, p: &str, a: &Attr) -> FileAttr {
        let nid = self.swap(a.ino);
        self.names.entry(nid).or_default().insert(p.to_string());
        self.fattr(a)
    }

    fn fattr(&self, a: &Attr) -> FileAttr {
        FileAttr {
            ino: INodeNo(self.swap(a.ino)),
            size: a.size,
            blocks: a.size.div_ceil(512),
            atime: a.mtime,
            mtime: a.mtime,
            ctime: a.ctime,
            crtime: a.ctime,
            kind: kind(a.kind),
            perm: a.mode as u16,
            nlink: a.nlink,
            uid: a.uid,
            gid: a.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    /// Names below a renamed path follow it.
    // ponytail: scans every known name per rename; renames are rare (imports).
    fn renamed(&mut self, src: &str, dst: &str) {
        for set in self.names.values_mut() {
            let moved: Vec<String> = set
                .iter()
                .filter(|n| {
                    n.strip_prefix(src)
                        .is_some_and(|r| r.is_empty() || r.starts_with('/'))
                })
                .cloned()
                .collect();
            for n in moved {
                set.remove(&n);
                set.insert(format!("{dst}{}", &n[src.len()..]));
            }
        }
    }

    fn add_file(&mut self, nid: u64, f: File) -> u64 {
        let fh = self.next_fh;
        self.next_fh += 1;
        self.files.insert(fh, (nid, f));
        fh
    }

    /// O_TRUNC arrives here (FUSE_ATOMIC_O_TRUNC): truncating to empty needs no
    /// copy-up, so it works on a lower file over the copy-up limit.
    fn open_file(&mut self, p: &str, flags: i32, kill_suid_gid: bool) -> R<File> {
        if flags & O_TRUNC != 0 {
            let set = SetAttr {
                size: Some(0),
                mtime: Some(SystemTime::now()),
                kill_suid_gid,
                ..SetAttr::default()
            };
            self.tree.setattr(p, set)?;
        }
        let write = flags & O_ACCMODE != O_RDONLY || flags & O_TRUNC != 0;
        if write {
            self.tree.open_write(p)
        } else {
            self.tree.open_read(p)
        }
    }
}

fn kind(k: Kind) -> FileType {
    match k {
        Kind::File => FileType::RegularFile,
        Kind::Dir => FileType::Directory,
        Kind::Symlink => FileType::Symlink,
    }
}

fn errno(e: io::Error) -> i32 {
    e.raw_os_error().unwrap_or(libc::EIO)
}

fn err(e: i32) -> Errno {
    Errno::from_i32(e)
}

impl Filesystem for ShadowFs {
    fn init(&mut self, _r: &Request, cfg: &mut KernelConfig) -> io::Result<()> {
        // Else the kernel drops O_TRUNC from open and truncates after it, too late
        // for a file over the copy-up limit.
        if let Err(e) = cfg.add_capabilities(InitFlags::FUSE_ATOMIC_O_TRUNC) {
            eprintln!("shadowfs: kernel refused {e:?}; O_TRUNC opens copy up first");
        }
        // setattr, open and write clear setuid/setgid themselves when asked (the tree has
        // no xattrs, so no security.capability to drop); else the kernel sends a mode change.
        if let Err(e) = cfg.add_capabilities(InitFlags::FUSE_HANDLE_KILLPRIV_V2) {
            eprintln!("shadowfs: kernel refused {e:?}; it clears setuid/setgid itself");
        }
        Ok(())
    }

    fn lookup(&self, _r: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let mut s = self.lock();
        let res = s.child(parent, name).and_then(|p| {
            let a = s.tree.lookup(&p).ok_or(ENOENT)?;
            Ok(s.entry(&p, &a))
        });
        match res {
            Ok(a) => reply.entry(&TTL, &a, Generation(0)),
            Err(e) => reply.error(err(e)),
        }
    }

    fn getattr(&self, _r: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        let mut s = self.lock();
        let res = s.path(ino).and_then(|p| s.tree.lookup(&p).ok_or(ENOENT));
        match res {
            Ok(a) => reply.attr(&TTL, &s.fattr(&a)),
            Err(e) => reply.error(err(e)),
        }
    }

    fn setattr(
        &self,
        r: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        _fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        let mut s = self.lock();
        let set = SetAttr {
            mode,
            uid,
            gid,
            size,
            mtime: mtime.map(|t| match t {
                TimeOrNow::SpecificTime(t) => t,
                TimeOrNow::Now => SystemTime::now(),
            }),
            caller: r.uid().zip(r.gid()),
            kill_suid_gid,
        };
        let res = s.path(ino).and_then(|p| {
            if (mode, uid, gid, size, set.mtime) == (None, None, None, None, None) {
                // atime only: nothing the shadow keeps.
                s.tree.lookup(&p).ok_or(ENOENT)
            } else {
                s.tree.setattr(&p, set)
            }
        });
        match res {
            Ok(a) => reply.attr(&TTL, &s.fattr(&a)),
            Err(e) => reply.error(err(e)),
        }
    }

    fn readlink(&self, _r: &Request, ino: INodeNo, reply: ReplyData) {
        let mut s = self.lock();
        match s.path(ino).and_then(|p| s.tree.readlink(&p)) {
            Ok(t) => reply.data(t.as_os_str().as_bytes()),
            Err(e) => reply.error(err(e)),
        }
    }

    fn mkdir(
        &self,
        _r: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        umask: u32,
        owner: Owner,
        reply: ReplyEntry,
    ) {
        let mut s = self.lock();
        let res = s.child(parent, name).and_then(|p| {
            let a = s.tree.mkdir(&p, mode & !umask, (owner.uid, owner.gid))?;
            Ok(s.entry(&p, &a))
        });
        match res {
            Ok(a) => reply.entry(&TTL, &a, Generation(0)),
            Err(e) => reply.error(err(e)),
        }
    }

    fn unlink(&self, _r: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let mut s = self.lock();
        match s.child(parent, name).and_then(|p| s.tree.unlink(&p)) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(err(e)),
        }
    }

    fn rmdir(&self, _r: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let mut s = self.lock();
        match s.child(parent, name).and_then(|p| s.tree.rmdir(&p)) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(err(e)),
        }
    }

    fn symlink(
        &self,
        _r: &Request,
        parent: INodeNo,
        link_name: &OsStr,
        target: &Path,
        owner: Owner,
        reply: ReplyEntry,
    ) {
        let mut s = self.lock();
        let res = s.child(parent, link_name).and_then(|p| {
            let a = s.tree.symlink(&p, target, (owner.uid, owner.gid))?;
            Ok(s.entry(&p, &a))
        });
        match res {
            Ok(a) => reply.entry(&TTL, &a, Generation(0)),
            Err(e) => reply.error(err(e)),
        }
    }

    fn rename(
        &self,
        _r: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: RenameFlags,
        _owner: Option<Owner>,
        reply: ReplyEmpty,
    ) {
        let mut s = self.lock();
        let res = (|| {
            if flags.intersects(RenameFlags::RENAME_EXCHANGE | RenameFlags::RENAME_WHITEOUT) {
                return Err(EINVAL);
            }
            let (src, dst) = (s.child(parent, name)?, s.child(newparent, newname)?);
            let noreplace = flags.contains(RenameFlags::RENAME_NOREPLACE);
            s.tree.rename(&src, &dst, noreplace)?;
            s.renamed(&src, &dst);
            Ok(())
        })();
        match res {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(err(e)),
        }
    }

    fn link(
        &self,
        _r: &Request,
        ino: INodeNo,
        newparent: INodeNo,
        newname: &OsStr,
        reply: ReplyEntry,
    ) {
        let mut s = self.lock();
        let res = (|| {
            let src = s.path(ino)?;
            let dst = s.child(newparent, newname)?;
            let a = s.tree.link(&src, &dst)?;
            Ok(s.entry(&dst, &a))
        })();
        match res {
            Ok(a) => reply.entry(&TTL, &a, Generation(0)),
            Err(e) => reply.error(err(e)),
        }
    }

    fn open(
        &self,
        _r: &Request,
        ino: INodeNo,
        flags: OpenFlags,
        kill_suid_gid: bool,
        reply: ReplyOpen,
    ) {
        let mut s = self.lock();
        let res = s
            .path(ino)
            .and_then(|p| s.open_file(&p, flags.0, kill_suid_gid))
            .map(|f| s.add_file(ino.0, f));
        match res {
            Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
            Err(e) => reply.error(err(e)),
        }
    }

    fn read(
        &self,
        _r: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let s = self.lock();
        let Some((_, f)) = s.files.get(&fh.0) else {
            return reply.error(err(EBADF));
        };
        let mut buf = vec![0; size as usize];
        let mut n = 0;
        while n < buf.len() {
            match f.read_at(&mut buf[n..], offset + n as u64) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return reply.error(err(errno(e))),
            }
        }
        reply.data(&buf[..n]);
    }

    fn write(
        &self,
        _r: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        write_flags: WriteFlags,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let mut s = self.lock();
        let res = (|| {
            // The current name: a rename since open moves the entry with it.
            let p = s.path(ino)?;
            let kill = write_flags.contains(WriteFlags::FUSE_WRITE_KILL_SUIDGID);
            s.tree.note_write(&p, offset + data.len() as u64, kill)?;
            let (_, f) = s.files.get(&fh.0).ok_or(EBADF)?;
            f.write_all_at(data, offset).map_err(errno)
        })();
        match res {
            Ok(()) => reply.written(data.len() as u32),
            Err(e) => reply.error(err(e)),
        }
    }

    fn flush(
        &self,
        _r: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn release(
        &self,
        _r: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        self.lock().files.remove(&fh.0);
        reply.ok();
    }

    fn fsync(&self, _r: &Request, _ino: INodeNo, fh: FileHandle, _ds: bool, reply: ReplyEmpty) {
        let s = self.lock();
        match s.files.get(&fh.0).map(|(_, f)| f.sync_data()) {
            Some(Err(e)) => reply.error(err(errno(e))),
            _ => reply.ok(),
        }
    }

    fn opendir(&self, _r: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        let mut s = self.lock();
        let res = s.path(ino).and_then(|p| {
            let mut list = vec![
                (".".to_string(), ino.0, FileType::Directory),
                ("..".to_string(), ino.0, FileType::Directory),
            ];
            for (name, a) in s.tree.readdir(&p)? {
                list.push((name, s.swap(a.ino), kind(a.kind)));
            }
            let fh = s.next_fh;
            s.next_fh += 1;
            s.dirs.insert(fh, list);
            Ok(fh)
        });
        match res {
            Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
            Err(e) => reply.error(err(e)),
        }
    }

    fn readdir(
        &self,
        _r: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let s = self.lock();
        let Some(list) = s.dirs.get(&fh.0) else {
            return reply.error(err(EBADF));
        };
        for (i, (name, nid, k)) in list.iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo(*nid), i as u64 + 1, *k, name) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(
        &self,
        _r: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        reply: ReplyEmpty,
    ) {
        self.lock().dirs.remove(&fh.0);
        reply.ok();
    }

    /// The downloads lower's numbers, so Scryer's free-space check sees real room.
    fn statfs(&self, _r: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        let s = self.lock();
        let Ok(c) = CString::new(s.statfs_path.as_os_str().as_bytes()) else {
            return reply.error(err(EINVAL));
        };
        let mut v: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut v) } != 0 {
            return reply.error(err(errno(io::Error::last_os_error())));
        }
        reply.statfs(
            v.f_blocks,
            v.f_bfree,
            v.f_bavail,
            v.f_files,
            v.f_ffree,
            v.f_bsize as u32,
            v.f_namemax as u32,
            v.f_frsize as u32,
        );
    }

    fn create(
        &self,
        _r: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        umask: u32,
        _flags: i32,
        _kill_suid_gid: bool,
        owner: Owner,
        reply: ReplyCreate,
    ) {
        let mut s = self.lock();
        let res = s.child(parent, name).and_then(|p| {
            let a = s.tree.create(&p, mode & !umask, (owner.uid, owner.gid))?;
            let f = s.tree.open_write(&p)?;
            let fa = s.entry(&p, &a);
            Ok((fa, s.add_file(fa.ino.0, f)))
        });
        match res {
            Ok((a, fh)) => {
                reply.created(&TTL, &a, Generation(0), FileHandle(fh), FopenFlags::empty())
            }
            Err(e) => reply.error(err(e)),
        }
    }
}
