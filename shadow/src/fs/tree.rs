//! Pure virtual tree behind shadowfs. The library is pinned once (a snapshot of
//! every name and its metadata); downloads stay live. Every change is an entry in
//! the journal, never a write to a lower path. A hard link is two names holding
//! the same entry (same `ino`), so either name survives the other's removal and
//! keeps its metadata after the lower file is gone.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use chrono::Utc;
use libc::{
    EBADF, EBUSY, EEXIST, EINVAL, EIO, EISDIR, ENOENT, ENOSPC, ENOTDIR, ENOTEMPTY, EPERM, EROFS,
};
use serde::{Deserialize, Serialize};

use super::lower::{Lowers, is_dir, is_symlink};
use crate::journal::{FsEvent, FsOp, Journal};

pub type Errno = i32;
/// libc's are u16 on macOS.
const S_ISGID: u32 = 0o2000;
const S_ISUID: u32 = 0o4000;
/// Inodes of entries born in the shadow: `SCRATCH_INO | id`.
pub const SCRATCH_INO: u64 = 1 << 63;
/// Fixed directories above the roots (`/`, `/media`, ...).
// ponytail: assumes NFS file ids never set the top two bits.
pub const SYNTH_INO: u64 = 1 << 62;
/// A lower inode number already held by an entry for another object (the number
/// was freed and reused, or comes from another device) is shown as
/// `ino | gen << GEN_SHIFT`, `gen` in `1..GENS`.
// ponytail: assumes lower inos < 2^48; past 15 reuses of one number the live file
// shares it with a stale entry again.
const GEN_SHIFT: u32 = 48;
const GENS: u64 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    File,
    Dir,
    Symlink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attr {
    pub ino: u64,
    pub size: u64,
    /// Permission bits only (`& 0o7777`); the type is `kind`.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub nlink: u32,
    pub mtime: SystemTime,
    pub ctime: SystemTime,
    pub kind: Kind,
}

/// A lower object as it was when its entry was taken. Inode numbers are reused,
/// so a live lower is the same object only if number, size and mtime all match
/// (mtime, unlike ctime, survives link and unlink).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LowerId {
    pub path: PathBuf,
    pub ino: u64,
    pub size: u64,
    pub mtime: SystemTime,
}

impl LowerId {
    fn same_object(&self, o: &LowerId) -> bool {
        (self.ino, self.size, self.mtime) == (o.ino, o.size, o.mtime)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredEntry {
    /// Metadata snapshot of a lower object and where its bytes come from. A pinned
    /// directory keeps showing its live lower children (downloads only).
    Pinned(Attr, LowerId),
    /// Bytes live in `scratch_dir/<id>`.
    Scratch {
        id: u64,
        attr: Attr,
    },
    Symlink {
        attr: Attr,
        target: PathBuf,
    },
    /// Virtual directory: lists only entries, never a lower (pinned library dirs,
    /// mkdir, moved directories).
    Dir(Attr),
    /// Hides a live downloads path.
    Whiteout,
}

impl StoredEntry {
    pub fn attr(&self) -> Option<&Attr> {
        match self {
            StoredEntry::Pinned(a, _)
            | StoredEntry::Scratch { attr: a, .. }
            | StoredEntry::Symlink { attr: a, .. }
            | StoredEntry::Dir(a) => Some(a),
            StoredEntry::Whiteout => None,
        }
    }
    fn attr_mut(&mut self) -> Option<&mut Attr> {
        match self {
            StoredEntry::Pinned(a, _)
            | StoredEntry::Scratch { attr: a, .. }
            | StoredEntry::Symlink { attr: a, .. }
            | StoredEntry::Dir(a) => Some(a),
            StoredEntry::Whiteout => None,
        }
    }
    /// The inode this entry shows: shared by hard links, and taken for numbering.
    fn ino(&self) -> Option<u64> {
        self.attr().map(|a| a.ino)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SetAttr {
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub size: Option<u64>,
    pub mtime: Option<SystemTime>,
    /// The requester's (uid, gid); `None` (unknown) is never privileged.
    pub caller: Option<(u32, u32)>,
    /// The kernel asks for setuid and setgid to be cleared (FUSE_HANDLE_KILLPRIV_V2).
    pub kill_suid_gid: bool,
}

pub struct Roots {
    /// (vpath prefix, lower dir), e.g. ("/media/tv", "/media/media/tv").
    pub library: Vec<(String, PathBuf)>,
    pub downloads: (String, PathBuf),
}

enum Node {
    Entry(StoredEntry),
    Lower(LowerId, Attr),
    Synth(Attr),
}

pub struct Tree {
    journal: Journal,
    roots: Roots,
    /// The lower roots, pinned as directory fds: every lower access goes through them.
    lowers: Lowers,
    scratch_dir: PathBuf,
    scratch_cap: u64,
    copyup_limit: u64,
    entries: BTreeMap<String, StoredEntry>,
    /// Names per shown inode: `nlink`, every name a change must reach, and which
    /// numbers are taken.
    by_ino: HashMap<u64, BTreeSet<String>>,
    synth: BTreeMap<String, u64>,
    scratch_used: u64,
    next_id: u64,
    /// Names and lower inodes whose `VanishedRead` this process journaled: a sweep
    /// retrying them adds nothing.
    vanished: RefCell<HashSet<(String, u64)>>,
}

impl Tree {
    pub fn open(
        journal: Journal,
        roots: Roots,
        scratch_dir: PathBuf,
        scratch_cap: u64,
        copyup_limit: u64,
    ) -> Result<Tree> {
        ensure_outside_lowers(&scratch_dir, &roots)?;
        fs::create_dir_all(&scratch_dir)?;
        let lowers = Lowers::open(
            roots
                .library
                .iter()
                .map(|(_, l)| l.as_path())
                .chain([roots.downloads.1.as_path()]),
        )?;
        let prefixes: Vec<&str> = roots
            .library
            .iter()
            .map(|(v, _)| v.as_str())
            .chain([roots.downloads.0.as_str()])
            .collect();
        let mut synth = BTreeSet::new();
        for p in &prefixes {
            if !p.starts_with('/') || p.ends_with('/') || p.contains("//") {
                bail!("root {p:?} must be absolute, without a trailing slash");
            }
            if let Some(q) = prefixes.iter().find(|q| *q != p && under(p, q)) {
                bail!("root {p:?} is nested in {q:?}");
            }
            let mut a = *p;
            while a != "/" {
                a = parent(a);
                synth.insert(a.to_string());
            }
        }
        let synth = synth
            .into_iter()
            .enumerate()
            .map(|(i, p)| (p, SYNTH_INO | (i as u64 + 1)))
            .collect();
        let mut t = Tree {
            journal,
            roots,
            lowers,
            scratch_dir,
            scratch_cap,
            copyup_limit,
            entries: BTreeMap::new(),
            by_ino: HashMap::new(),
            synth,
            scratch_used: 0,
            next_id: 1,
            vanished: RefCell::default(),
        };
        let mut sizes = BTreeMap::new();
        for (k, e) in t.journal.entries::<StoredEntry>()? {
            if let StoredEntry::Scratch { id, attr } = &e {
                sizes.insert(*id, attr.size);
                t.next_id = t.next_id.max(id + 1);
            }
            if let Some(a) = e.attr().filter(|a| a.ino & SCRATCH_INO != 0) {
                t.next_id = t.next_id.max((a.ino & !SCRATCH_INO) + 1);
            }
            t.set(k, Some(e));
        }
        t.scratch_used = sizes.values().sum();
        Ok(t)
    }

    /// Snapshots each library root not pinned yet, one transaction per call; the
    /// root's own entry is the "pinned" marker. Returns the number of entries stored.
    pub fn pin_library(&mut self) -> Result<usize> {
        let mut puts = Vec::new();
        for (v, l) in self.roots.library.clone() {
            if !self.entries.contains_key(&v) {
                pin_walk(&self.lowers, &v, &l, &mut puts)?;
            }
        }
        // Numbered one by one into memory, so pinned hard links share an inode and
        // a number taken by another object is remapped; undone if the journal fails.
        let mut undo = Vec::with_capacity(puts.len());
        for (k, e) in &mut puts {
            let low = match &*e {
                StoredEntry::Pinned(_, low) => Some(low.clone()),
                _ => None,
            };
            let a = e.attr_mut().expect("pin stores no whiteouts");
            a.ino = self.present_ino(a.ino, a.kind, low.as_ref());
            undo.push((k.clone(), self.set(k.clone(), Some(e.clone()))));
        }
        let put_refs: Vec<(&str, &StoredEntry)> =
            puts.iter().map(|(k, e)| (k.as_str(), e)).collect();
        if let Err(err) = self.journal.apply_batch(&put_refs, &[], None) {
            for (k, old) in undo.into_iter().rev() {
                self.set(k, old);
            }
            bail!("journal write failed: {err}");
        }
        Ok(puts.len())
    }

    pub fn lookup(&self, vpath: &str) -> Option<Attr> {
        self.resolve(vpath).map(|n| self.attr(&n))
    }

    pub fn readdir(&self, vpath: &str) -> Result<Vec<(String, Attr)>, Errno> {
        let node = self.resolve(vpath).ok_or(ENOENT)?;
        if self.attr(&node).kind != Kind::Dir {
            return Err(ENOTDIR);
        }
        let mut out = BTreeMap::new();
        let mut add = |name: &str, t: &Tree| {
            if let Some(n) = t.resolve(&join(vpath, name)) {
                out.insert(name.to_string(), t.attr(&n));
            }
        };
        match &node {
            Node::Synth(_) => {
                let fixed = self.synth.keys().map(String::as_str).chain(self.prefixes());
                for k in fixed.filter(|k| *k != "/" && parent(k) == vpath) {
                    add(&k[k.rfind('/').unwrap() + 1..], self);
                }
            }
            Node::Lower(..) | Node::Entry(StoredEntry::Pinned(..)) => {
                if let Some(l) = self.dl_lower(vpath) {
                    for name in self.lowers.read_dir(&l).map_err(errno)? {
                        // ponytail: non-UTF-8 lower names are invisible (vpaths are String).
                        if let Ok(name) = name.into_string() {
                            add(&name, self);
                        }
                    }
                }
            }
            _ => {}
        }
        for name in self.child_names(vpath) {
            add(&name, self);
        }
        Ok(out.into_iter().collect())
    }

    pub fn link(&mut self, src: &str, dst: &str) -> Result<Attr, Errno> {
        self.writable(dst, "link")?;
        let node = self.resolve(src).ok_or(ENOENT)?;
        if self.attr(&node).kind == Kind::Dir {
            return Err(EPERM);
        }
        self.parent_dir(dst)?;
        if self.lookup(dst).is_some() {
            return Err(EEXIST);
        }
        let live = matches!(node, Node::Lower(..));
        let e = self.materialize(node)?;
        let size = e.attr().map(|a| a.size);
        let mut puts = vec![(dst.to_string(), e.clone())];
        if live {
            // Freeze the live source too, so both names report one identity.
            puts.push((src.to_string(), e));
        }
        self.commit(
            puts,
            Vec::new(),
            Some(ev(FsOp::Link, src, Some(dst), size, "ok")),
        )?;
        self.lookup(dst).ok_or(EIO)
    }

    /// `noreplace` is RENAME_NOREPLACE (EEXIST when `dst` exists); the adapter
    /// refuses RENAME_EXCHANGE itself.
    pub fn rename(&mut self, src: &str, dst: &str, noreplace: bool) -> Result<(), Errno> {
        self.writable(src, "rename")?;
        self.writable(dst, "rename")?;
        let sa = self.lookup(src).ok_or(ENOENT)?;
        self.parent_dir(dst)?;
        if noreplace && self.lookup(dst).is_some() {
            return Err(EEXIST);
        }
        if src == dst {
            return Ok(());
        }
        if under(dst, src) {
            return Err(EINVAL);
        }
        if let Some(da) = self.lookup(dst) {
            match (sa.kind == Kind::Dir, da.kind == Kind::Dir) {
                (false, false) if da.ino == sa.ino => return Ok(()), // links of one file
                (false, true) => return Err(EISDIR),
                (true, false) => return Err(ENOTDIR),
                (true, true) if !self.readdir(dst)?.is_empty() => return Err(ENOTEMPTY),
                _ => {}
            }
        }
        let mut items = Vec::new();
        self.collect(src, String::new(), &mut items)?;
        let mut puts: Vec<(String, StoredEntry)> = items
            .into_iter()
            .map(|(rel, e)| (format!("{dst}{rel}"), e))
            .collect();
        let mut dels = self.subtree_keys(src);
        dels.extend(self.subtree_keys(dst));
        if self.lower_exists(src) {
            puts.push((src.to_string(), StoredEntry::Whiteout));
        }
        let size = (sa.kind != Kind::Dir).then_some(sa.size);
        self.commit(
            puts,
            dels,
            Some(ev(FsOp::Rename, src, Some(dst), size, "ok")),
        )
    }

    pub fn unlink(&mut self, p: &str) -> Result<(), Errno> {
        self.writable(p, "unlink")?;
        let a = self.lookup(p).ok_or(ENOENT)?;
        if a.kind == Kind::Dir {
            return Err(EISDIR);
        }
        self.remove(p, ev(FsOp::Unlink, p, None, Some(a.size), "ok"))
    }

    pub fn rmdir(&mut self, p: &str) -> Result<(), Errno> {
        self.writable(p, "rmdir")?;
        let a = self.lookup(p).ok_or(ENOENT)?;
        if a.kind != Kind::Dir {
            return Err(ENOTDIR);
        }
        if !self.readdir(p)?.is_empty() {
            return Err(ENOTEMPTY);
        }
        self.remove(p, ev(FsOp::Rmdir, p, None, None, "ok"))
    }

    pub fn mkdir(&mut self, p: &str, mode: u32, owner: (u32, u32)) -> Result<Attr, Errno> {
        self.new_entry(p, mode, owner, Kind::Dir, None)
    }

    /// A new entry belongs to `owner` (the caller's uid, gid), as on any filesystem;
    /// under a setgid directory its group is the directory's, and a new dir stays setgid.
    pub fn create(&mut self, p: &str, mode: u32, owner: (u32, u32)) -> Result<Attr, Errno> {
        self.new_entry(p, mode, owner, Kind::File, None)
    }

    pub fn symlink(&mut self, p: &str, target: &Path, owner: (u32, u32)) -> Result<Attr, Errno> {
        self.new_entry(p, 0o777, owner, Kind::Symlink, Some(target))
    }

    /// The scratch file (read and write) holding `p`'s bytes. A lower file is copied up
    /// first, only up to `copyup_limit` (else EROFS); the lower is never opened for writing.
    pub fn open_write(&mut self, p: &str) -> Result<fs::File, Errno> {
        let e = self.materialize(self.resolve(p).ok_or(ENOENT)?)?;
        let attr = *e.attr().ok_or(ENOENT)?;
        match e {
            StoredEntry::Scratch { id, .. } => self.open_scratch(id, true),
            StoredEntry::Pinned(_, ref low) if attr.kind == Kind::File => {
                if attr.size > self.copyup_limit {
                    return Err(self.refuse(p, "write EROFS", EROFS));
                }
                if self.scratch_used + attr.size > self.scratch_cap {
                    return Err(self.refuse(p, "not_exercised", ENOSPC));
                }
                let from = self.open_lower(p, &attr, low, true)?;
                let id = self.alloc_id();
                // Fresh file, not fs::copy: that would carry the lower's read-only mode.
                let mut w = self.create_scratch(id)?;
                // Only the checked size: bytes appended since do not pass the scratch cap.
                io::copy(&mut io::Read::take(&from, attr.size), &mut w).map_err(errno)?;
                let puts = self.with_links(p, e, |x| *x = StoredEntry::Scratch { id, attr });
                self.scratch_used += attr.size;
                self.commit(
                    puts,
                    Vec::new(),
                    Some(ev(FsOp::Write, p, None, Some(attr.size), "copy_up")),
                )?;
                self.open_scratch(id, true)
            }
            _ if attr.kind == Kind::Dir => Err(EISDIR),
            _ => Err(EINVAL),
        }
    }

    /// Call before writing bytes up to `new_len` into `p`'s scratch file (after
    /// `open_write`): the cap check, then size and mtime for every link.
    /// `kill_suid_gid`: the write carries FUSE_WRITE_KILL_SUIDGID.
    pub fn note_write(&mut self, p: &str, new_len: u64, kill_suid_gid: bool) -> Result<(), Errno> {
        let Some(e @ StoredEntry::Scratch { attr, .. }) = self.entries.get(p).cloned() else {
            return Err(EBADF);
        };
        let grow = new_len.saturating_sub(attr.size);
        if self.scratch_used + grow > self.scratch_cap {
            return Err(self.refuse(p, "not_exercised", ENOSPC));
        }
        let now = SystemTime::now();
        // ponytail: one SQLite row write per write call; batch if copy imports get slow.
        let puts = self.with_links(p, e, |x| {
            let a = x.attr_mut().unwrap();
            a.size = a.size.max(new_len);
            (a.mtime, a.ctime) = (now, now);
            if kill_suid_gid {
                a.mode &= !(S_ISUID | S_ISGID);
            }
        });
        self.scratch_used += grow;
        self.commit(puts, Vec::new(), None)
    }

    pub fn setattr(&mut self, p: &str, s: SetAttr) -> Result<Attr, Errno> {
        self.writable(p, "setattr")?;
        let node = self.resolve(p).ok_or(ENOENT)?;
        if let Some(n) = s.size {
            if self.attr(&node).kind != Kind::File {
                return Err(EISDIR);
            }
            self.truncate(p, node, n)?;
        }
        let e = self.materialize(self.resolve(p).ok_or(ENOENT)?)?;
        let now = SystemTime::now();
        let puts = self.with_links(p, e, |x| {
            let a = x.attr_mut().unwrap();
            let gid = s.gid.unwrap_or(a.gid);
            a.mode = s.mode.map_or(a.mode, |m| kept_mode(m, gid, s.caller));
            // A chown by anyone but root drops setuid/setgid of a non-directory, as the kernel does.
            let chown =
                (s.uid.is_some() || s.gid.is_some()) && s.caller.is_none_or(|(u, _)| u != 0);
            if s.kill_suid_gid || (chown && a.kind != Kind::Dir) {
                a.mode &= !(S_ISUID | S_ISGID);
            }
            a.uid = s.uid.unwrap_or(a.uid);
            a.gid = gid;
            // serde refuses a time before the epoch, and the entry must be stored.
            a.mtime = s.mtime.map_or(a.mtime, |t| t.max(UNIX_EPOCH));
            a.ctime = now;
        });
        let size = puts[0].1.attr().map(|a| a.size);
        self.commit(
            puts,
            Vec::new(),
            Some(ev(FsOp::Setattr, p, None, size, "ok")),
        )?;
        self.lookup(p).ok_or(EIO)
    }

    /// `p`'s bytes, opened for reading. A pinned file whose lower is gone or replaced
    /// (other inode or size, a symlink anywhere on its path) gives EIO and journals
    /// `VanishedRead` once; so does a live download that changed between lookup and open.
    pub fn open_read(&self, p: &str) -> Result<fs::File, Errno> {
        match self.resolve(p).ok_or(ENOENT)? {
            Node::Entry(StoredEntry::Scratch { id, .. }) => self.open_scratch(id, false),
            Node::Entry(StoredEntry::Pinned(a, low)) if a.kind == Kind::File => {
                self.open_lower(p, &a, &low, true)
            }
            // A live download grows while it is fetched: its size is not part of the check.
            Node::Lower(low, a) if a.kind == Kind::File => self.open_lower(p, &a, &low, false),
            n if self.attr(&n).kind == Kind::Dir => Err(EISDIR),
            _ => Err(EINVAL),
        }
    }

    /// The lower file `low` names, opened through the pinned roots and checked against
    /// it (regular file, root's device, inode, and size when `sized`): the fd that was
    /// checked is the one served or copied.
    fn open_lower(&self, p: &str, a: &Attr, low: &LowerId, sized: bool) -> Result<fs::File, Errno> {
        match self.lowers.open_file(&low.path) {
            Ok((f, st)) if st.st_ino == low.ino && (!sized || st.st_size as u64 == low.size) => {
                Ok(f)
            }
            _ => {
                if self.vanished.borrow_mut().insert((p.to_string(), low.ino)) {
                    let _ =
                        self.journal
                            .append(&ev(FsOp::VanishedRead, p, None, Some(a.size), "EIO"));
                }
                Err(EIO)
            }
        }
    }

    /// A scratch file (ours, on local disk), never through a symlink.
    fn open_scratch(&self, id: u64, write: bool) -> Result<fs::File, Errno> {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.scratch_path(id))
            .map_err(errno)
    }

    /// A fresh, empty scratch file for `id`. Whatever already sits at its path (a crash's
    /// orphan, a planted symlink or hard link) is unlinked, never written through.
    fn create_scratch(&self, id: u64) -> Result<fs::File, Errno> {
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.scratch_path(id);
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(errno(e)),
            _ => {}
        }
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(errno)
    }

    pub fn readlink(&self, p: &str) -> Result<PathBuf, Errno> {
        match self.resolve(p).ok_or(ENOENT)? {
            Node::Entry(StoredEntry::Symlink { target, .. }) => Ok(target),
            Node::Lower(low, a) if a.kind == Kind::Symlink => {
                self.lowers.read_link(&low.path).map_err(errno)
            }
            _ => Err(EINVAL),
        }
    }

    // ---- resolution ----

    fn prefixes(&self) -> impl Iterator<Item = &str> {
        self.roots
            .library
            .iter()
            .map(|(v, _)| v.as_str())
            .chain([self.roots.downloads.0.as_str()])
    }

    fn root_of(&self, p: &str) -> Option<&str> {
        self.prefixes().find(|r| under(p, r))
    }

    /// The live lower path of a downloads vpath (library lowers are never consulted).
    fn dl_lower(&self, p: &str) -> Option<PathBuf> {
        let (v, l) = &self.roots.downloads;
        under(p, v).then(|| match p[v.len()..].trim_start_matches('/') {
            "" => l.clone(),
            rest => l.join(rest),
        })
    }

    fn resolve(&self, p: &str) -> Option<Node> {
        if let Some(&ino) = self.synth.get(p) {
            return Some(Node::Synth(Attr {
                ino,
                size: 0,
                mode: 0o555,
                uid: 0,
                gid: 0,
                nlink: 2,
                mtime: UNIX_EPOCH,
                ctime: UNIX_EPOCH,
                kind: Kind::Dir,
            }));
        }
        let root = self.root_of(p)?;
        match self.entries.get(p) {
            Some(StoredEntry::Whiteout) => return None,
            Some(e) if !self.ghost(p, e) => return Some(Node::Entry(e.clone())),
            _ => {}
        }
        let lower = self.dl_lower(p)?;
        // Live only below lower-backed directories: no entry or a pinned dir.
        let mut a = p;
        while a != root {
            a = parent(a);
            match self.entries.get(a) {
                None => {}
                Some(StoredEntry::Pinned(at, _)) if at.kind == Kind::Dir => {}
                _ => return None,
            }
        }
        let (mut a, low) = stat_lower(&self.lowers, &lower).ok()?;
        a.ino = self.present_ino(low.ino, a.kind, Some(&low));
        Some(Node::Lower(low, a))
    }

    /// A downloads name frozen in place (`link` source, `setattr`) whose lower is
    /// gone or replaced: downloads stay live, so it resolves as if never stored.
    fn ghost(&self, p: &str, e: &StoredEntry) -> bool {
        let StoredEntry::Pinned(a, low) = e else {
            return false;
        };
        self.dl_lower(p).is_some_and(|l| l == low.path)
            && !self.lowers.lstat(&low.path).is_ok_and(|st| {
                st.st_ino == low.ino && (a.kind == Kind::Dir || st.st_size as u64 == low.size)
            })
    }

    /// The inode shown for a lower object whose own number is `raw`: shared with
    /// the entries pinned from the same object, never with another object's.
    /// Stateless, so it stays stable while the entries holding the number do.
    fn present_ino(&self, raw: u64, kind: Kind, low: Option<&LowerId>) -> u64 {
        let mut free = None;
        for g in 0..GENS {
            let c = raw | g << GEN_SHIFT;
            let Some(names) = self.by_ino.get(&c) else {
                free.get_or_insert(c);
                continue;
            };
            let same = names.iter().any(|n| match (self.entries.get(n), low) {
                (Some(StoredEntry::Pinned(a, held)), Some(low)) => {
                    a.kind == kind && held.same_object(low)
                }
                _ => false,
            });
            if same {
                return c;
            }
        }
        free.unwrap_or(raw)
    }

    /// Names of `p`'s inode still visible (ghosts drop out).
    fn live_names(&self, ino: u64) -> impl Iterator<Item = &String> {
        self.by_ino
            .get(&ino)
            .into_iter()
            .flatten()
            .filter(|n| !self.ghost(n, &self.entries[*n]))
    }

    fn attr(&self, n: &Node) -> Attr {
        match n {
            Node::Entry(e) => {
                let mut a = *e.attr().expect("whiteouts never resolve");
                if a.kind != Kind::Dir {
                    a.nlink = (self.live_names(a.ino).count() as u32).max(1);
                }
                a
            }
            Node::Lower(_, a) | Node::Synth(a) => *a,
        }
    }

    /// The entry a node becomes once stored (a live lower is frozen as `Pinned`).
    fn materialize(&self, n: Node) -> Result<StoredEntry, Errno> {
        match n {
            Node::Entry(e) => Ok(e),
            Node::Lower(low, attr) if attr.kind == Kind::Symlink => Ok(StoredEntry::Symlink {
                attr,
                target: self.lowers.read_link(&low.path).map_err(errno)?,
            }),
            Node::Lower(low, attr) => Ok(StoredEntry::Pinned(attr, low)),
            Node::Synth(_) => Err(EPERM),
        }
    }

    fn child_names(&self, p: &str) -> Vec<String> {
        let pre = if p == "/" {
            "/".to_string()
        } else {
            format!("{p}/")
        };
        // ponytail: scans the whole subtree; a children index if library roots get slow.
        self.entries
            .range(pre.clone()..)
            .take_while(|(k, _)| k.starts_with(&pre))
            .map(|(k, _)| &k[pre.len()..])
            .filter(|rest| !rest.contains('/'))
            .map(String::from)
            .collect()
    }

    /// `p` and every entry below it.
    fn subtree_keys(&self, p: &str) -> Vec<String> {
        let pre = format!("{p}/");
        self.entries
            .get_key_value(p)
            .map(|(k, _)| k.clone())
            .into_iter()
            .chain(
                self.entries
                    .range(pre.clone()..)
                    .take_while(|(k, _)| k.starts_with(&pre))
                    .map(|(k, _)| k.clone()),
            )
            .collect()
    }

    /// The visible subtree at `p` as entries keyed by path relative to `p`; moved
    /// directories become virtual `Dir`s carrying all their children.
    fn collect(
        &self,
        p: &str,
        rel: String,
        out: &mut Vec<(String, StoredEntry)>,
    ) -> Result<(), Errno> {
        let e = self.materialize(self.resolve(p).ok_or(ENOENT)?)?;
        match e {
            StoredEntry::Pinned(a, _) | StoredEntry::Dir(a) if a.kind == Kind::Dir => {
                out.push((rel.clone(), StoredEntry::Dir(a)));
                for (name, _) in self.readdir(p)? {
                    self.collect(&join(p, &name), format!("{rel}/{name}"), out)?;
                }
            }
            e => out.push((rel, e)),
        }
        Ok(())
    }

    fn lower_exists(&self, p: &str) -> bool {
        self.dl_lower(p)
            .is_some_and(|l| self.lowers.lstat(&l).is_ok())
    }

    fn parent_dir(&self, p: &str) -> Result<Attr, Errno> {
        let a = self.lookup(parent(p)).ok_or(ENOENT)?;
        if a.kind != Kind::Dir {
            return Err(ENOTDIR);
        }
        Ok(a)
    }

    /// `p` and its hard links, each with `f` applied; `e` is `p`'s own entry.
    fn with_links(
        &self,
        p: &str,
        mut e: StoredEntry,
        f: impl Fn(&mut StoredEntry),
    ) -> Vec<(String, StoredEntry)> {
        let ino = e
            .ino()
            .filter(|_| e.attr().is_some_and(|a| a.kind != Kind::Dir));
        f(&mut e);
        let mut out = vec![(p.to_string(), e)];
        for name in ino.into_iter().flat_map(|i| self.live_names(i)) {
            if name != p {
                let mut x = self.entries[name].clone();
                f(&mut x);
                out.push((name.clone(), x));
            }
        }
        out
    }

    // ---- mutation ----

    fn writable(&self, p: &str, what: &str) -> Result<(), Errno> {
        match self.root_of(p) {
            Some(r) if r != p => Ok(()),
            Some(_) => Err(self.refuse(p, &format!("{what} EBUSY"), EBUSY)),
            None => Err(self.refuse(p, &format!("{what} EPERM"), EPERM)),
        }
    }

    fn refuse(&self, p: &str, result: &str, e: Errno) -> Errno {
        let _ = self
            .journal
            .append(&ev(FsOp::Refused, p, None, None, result));
        e
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    fn scratch_path(&self, id: u64) -> PathBuf {
        self.scratch_dir.join(id.to_string())
    }

    fn new_entry(
        &mut self,
        p: &str,
        mode: u32,
        (uid, gid): (u32, u32),
        kind: Kind,
        target: Option<&Path>,
    ) -> Result<Attr, Errno> {
        let (op, what) = match kind {
            Kind::Dir => (FsOp::Mkdir, "mkdir"),
            Kind::File => (FsOp::Create, "create"),
            Kind::Symlink => (FsOp::Symlink, "symlink"),
        };
        self.writable(p, what)?;
        let pa = self.parent_dir(p)?;
        if self.lookup(p).is_some() {
            return Err(EEXIST);
        }
        let setgid = pa.mode & S_ISGID != 0;
        let owner_gid = if setgid { pa.gid } else { gid };
        let id = self.alloc_id();
        let now = SystemTime::now();
        let attr = Attr {
            ino: SCRATCH_INO | id,
            size: target.map_or(0, |t| t.as_os_str().len() as u64),
            mode: kept_mode(mode, owner_gid, Some((uid, gid)))
                | if setgid && kind == Kind::Dir {
                    S_ISGID
                } else {
                    0
                },
            uid,
            gid: owner_gid,
            nlink: if kind == Kind::Dir { 2 } else { 1 },
            mtime: now,
            ctime: now,
            kind,
        };
        let e = match (kind, target) {
            (Kind::Dir, _) => StoredEntry::Dir(attr),
            (Kind::Symlink, Some(t)) => StoredEntry::Symlink {
                attr,
                target: t.to_path_buf(),
            },
            _ => {
                self.create_scratch(id)?;
                StoredEntry::Scratch { id, attr }
            }
        };
        let size = (kind == Kind::File).then_some(0);
        let t = target.map(|t| t.to_string_lossy());
        self.commit(
            vec![(p.to_string(), e)],
            Vec::new(),
            Some(ev(op, p, t.as_deref(), size, "ok")),
        )?;
        self.lookup(p).ok_or(EIO)
    }

    fn remove(&mut self, p: &str, e: FsEvent) -> Result<(), Errno> {
        let puts = if self.lower_exists(p) {
            vec![(p.to_string(), StoredEntry::Whiteout)]
        } else {
            Vec::new()
        };
        self.commit(puts, self.subtree_keys(p), Some(e))
    }

    fn truncate(&mut self, p: &str, node: Node, n: u64) -> Result<(), Errno> {
        let e = self.materialize(node)?;
        if !matches!(e, StoredEntry::Scratch { .. }) {
            if n == 0 {
                // Truncating to empty needs no copy-up: a fresh scratch file, same identity.
                let id = self.alloc_id();
                self.create_scratch(id)?;
                let puts = self.with_links(p, e, |x| {
                    let mut attr = *x.attr().unwrap();
                    attr.size = 0;
                    *x = StoredEntry::Scratch { id, attr }
                });
                return self.commit(puts, Vec::new(), None);
            }
            self.open_write(p)?;
        }
        let Some(e @ StoredEntry::Scratch { id, attr }) = self.entries.get(p).cloned() else {
            return Err(EIO);
        };
        if n > attr.size {
            self.note_write(p, n, false)?;
        } else {
            self.scratch_used = self.scratch_used.saturating_sub(attr.size - n);
        }
        self.open_scratch(id, true)?.set_len(n).map_err(errno)?;
        let puts = self.with_links(p, self.entries.get(p).cloned().unwrap_or(e), |x| {
            x.attr_mut().unwrap().size = n
        });
        self.commit(puts, Vec::new(), None)
    }

    /// Journal first (one transaction), then memory; drops scratch files no name uses.
    fn commit(
        &mut self,
        puts: Vec<(String, StoredEntry)>,
        dels: Vec<String>,
        ev: Option<FsEvent>,
    ) -> Result<(), Errno> {
        let put_keys: HashSet<&str> = puts.iter().map(|(k, _)| k.as_str()).collect();
        let dels: Vec<String> = dels
            .into_iter()
            .filter(|d| !put_keys.contains(d.as_str()))
            .collect();
        let put_refs: Vec<(&str, &StoredEntry)> =
            puts.iter().map(|(k, e)| (k.as_str(), e)).collect();
        let del_refs: Vec<&str> = dels.iter().map(String::as_str).collect();
        self.journal
            .apply_batch(&put_refs, &del_refs, ev.as_ref())
            .map_err(|_| EIO)?;
        let mut olds = Vec::new();
        for (k, e) in puts {
            olds.extend(self.set(k, Some(e)));
        }
        for k in dels {
            olds.extend(self.set(k, None));
        }
        let mut gone = BTreeMap::new();
        for old in olds {
            if let StoredEntry::Scratch { id, attr } = old {
                gone.insert(id, (attr.ino, attr.size));
            }
        }
        for (id, (ino, size)) in gone {
            let used = self.by_ino.get(&ino).is_some_and(|names| {
                names.iter().any(|n| {
                    matches!(self.entries.get(n), Some(StoredEntry::Scratch { id: i, .. }) if *i == id)
                })
            });
            if !used {
                let _ = fs::remove_file(self.scratch_path(id));
                self.scratch_used = self.scratch_used.saturating_sub(size);
            }
        }
        Ok(())
    }

    /// In-memory put/remove keeping `by_ino` in step. Returns the old entry.
    fn set(&mut self, k: String, e: Option<StoredEntry>) -> Option<StoredEntry> {
        let new_ino = e.as_ref().and_then(StoredEntry::ino);
        if let Some(ino) = new_ino {
            self.by_ino.entry(ino).or_default().insert(k.clone());
        }
        let old = match e {
            Some(e) => self.entries.insert(k.clone(), e),
            None => self.entries.remove(&k),
        };
        if let Some(ino) = old.as_ref().and_then(StoredEntry::ino)
            && Some(ino) != new_ino
            && let Some(names) = self.by_ino.get_mut(&ino)
        {
            names.remove(&k);
            if names.is_empty() {
                self.by_ino.remove(&ino);
            }
        }
        old
    }
}

/// The permission bits a requester may set on an entry of group `gid`: never setuid
/// (nothing in a shadow is run), setgid only for root or a requester whose group is
/// `gid`. FUSE does not pass supplementary groups, so membership by one of those does
/// not count; an unknown requester (`None`) is never privileged.
fn kept_mode(mode: u32, gid: u32, caller: Option<(u32, u32)>) -> u32 {
    let mut m = mode & 0o7777 & !S_ISUID;
    if !caller.is_some_and(|(u, g)| u == 0 || g == gid) {
        m &= !S_ISGID;
    }
    m
}

fn pin_walk(
    lowers: &Lowers,
    v: &str,
    l: &Path,
    out: &mut Vec<(String, StoredEntry)>,
) -> Result<()> {
    let (a, low) = stat_lower(lowers, l)?;
    match a.kind {
        Kind::Dir => {
            out.push((v.to_string(), StoredEntry::Dir(a)));
            for name in lowers.read_dir(l)? {
                // ponytail: non-UTF-8 names are not pinned (vpaths are String).
                if let Ok(name) = name.into_string() {
                    pin_walk(lowers, &join(v, &name), &l.join(&name), out)?;
                }
            }
        }
        Kind::File => out.push((v.to_string(), StoredEntry::Pinned(a, low))),
        Kind::Symlink => out.push((
            v.to_string(),
            StoredEntry::Symlink {
                attr: a,
                target: lowers.read_link(l)?,
            },
        )),
    }
    Ok(())
}

/// Attr (with the lower's own inode number) and identity of a lower path.
fn stat_lower(lowers: &Lowers, path: &Path) -> io::Result<(Attr, LowerId)> {
    let st = lowers.lstat(path)?;
    let a = attr_of(&st);
    let low = LowerId {
        path: path.to_path_buf(),
        ino: a.ino,
        size: a.size,
        mtime: a.mtime,
    };
    Ok((a, low))
}

/// Refuses a path the shadow creates and writes (scratch, state) inside a lower
/// root, or a lower root inside it: the lowers must stay untouched even if their
/// read-only mount is missing.
pub fn ensure_outside_lowers(p: &Path, roots: &Roots) -> Result<()> {
    let p = canonical(p)?;
    for l in roots
        .library
        .iter()
        .map(|(_, l)| l)
        .chain([&roots.downloads.1])
    {
        let l = canonical(l)?;
        if p.starts_with(&l) || l.starts_with(&p) {
            bail!("{} overlaps the lower {}", p.display(), l.display());
        }
    }
    Ok(())
}

/// Canonical form of a path that may not exist yet: its nearest existing
/// ancestor resolved, the rest appended.
fn canonical(p: &Path) -> Result<PathBuf> {
    let p = std::path::absolute(p)?;
    let mut rest = Vec::new();
    let mut a = p.as_path();
    loop {
        if let Ok(c) = a.canonicalize() {
            return Ok(rest.iter().rev().fold(c, |c, n| c.join(n)));
        }
        rest.push(
            a.file_name()
                .ok_or_else(|| anyhow!("cannot resolve {}", p.display()))?,
        );
        a = a
            .parent()
            .ok_or_else(|| anyhow!("cannot resolve {}", p.display()))?;
    }
}

// The casts absorb the platforms' field types (macOS: u16 mode and nlink).
#[allow(clippy::unnecessary_cast)]
fn attr_of(st: &libc::stat) -> Attr {
    let time = |s: i64, ns: i64| UNIX_EPOCH + Duration::new(s.max(0) as u64, ns as u32);
    Attr {
        ino: st.st_ino as u64,
        size: st.st_size as u64,
        mode: st.st_mode as u32 & 0o7777,
        uid: st.st_uid,
        gid: st.st_gid,
        nlink: st.st_nlink as u32,
        // Clamped: serde refuses a time before the epoch.
        mtime: time(st.st_mtime as i64, st.st_mtime_nsec as i64),
        ctime: time(st.st_ctime as i64, st.st_ctime_nsec as i64),
        kind: if is_dir(st) {
            Kind::Dir
        } else if is_symlink(st) {
            Kind::Symlink
        } else {
            Kind::File
        },
    }
}

fn ev(op: FsOp, path: &str, path2: Option<&str>, size: Option<u64>, result: &str) -> FsEvent {
    FsEvent {
        at: Utc::now(),
        op,
        path: path.to_string(),
        path2: path2.map(String::from),
        size,
        result: result.to_string(),
    }
}

fn errno(e: io::Error) -> Errno {
    e.raw_os_error().unwrap_or(EIO)
}

/// `p` is `root` or below it.
fn under(p: &str, root: &str) -> bool {
    p.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn parent(p: &str) -> &str {
    match p.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &p[..i],
    }
}

fn join(p: &str, name: &str) -> String {
    if p == "/" {
        format!("/{name}")
    } else {
        format!("{p}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{FsOp, Journal};
    use std::collections::BTreeMap;
    use std::collections::hash_map::DefaultHasher;
    use std::fs;
    use std::hash::Hasher;
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const LIB_EP: &str = "/media/tv/Show/S01E01.mkv";
    const DL_EP: &str = "/torrent/downloads/Show.S01E01/ep.mkv";
    const IMPORT: &str = "/media/tv/Show/S01E02.mkv";

    struct Fx {
        d: tempfile::TempDir,
    }

    impl Fx {
        fn new() -> Fx {
            let d = tempfile::tempdir().unwrap();
            let lower = d.path().join("lower");
            fs::create_dir_all(lower.join("tv/Show")).unwrap();
            fs::create_dir_all(lower.join("dl/Show.S01E01")).unwrap();
            fs::write(lower.join("tv/Show/S01E01.mkv"), b"pinned library bytes").unwrap();
            fs::write(
                lower.join("dl/Show.S01E01/ep.mkv"),
                b"download payload bytes",
            )
            .unwrap();
            fs::create_dir_all(d.path().join("state")).unwrap();
            let fx = Fx { d };
            fx.lock();
            fx
        }
        fn lower(&self) -> PathBuf {
            self.d.path().join("lower")
        }
        fn roots(&self) -> Roots {
            Roots {
                library: vec![("/media/tv".into(), self.lower().join("tv"))],
                downloads: ("/torrent/downloads".into(), self.lower().join("dl")),
            }
        }
        fn open(&self, cap: u64, limit: u64) -> Tree {
            let state = self.d.path().join("state");
            let j = Journal::open(&state.join("journal.db")).unwrap();
            Tree::open(j, self.roots(), state.join("scratch"), cap, limit).unwrap()
        }
        fn tree(&self) -> Tree {
            let mut t = self.open(1 << 30, 64 << 20);
            t.pin_library().unwrap();
            t
        }
        /// Read-only lowers, so a stray write fails loudly instead of passing.
        fn lock(&self) {
            chmod_all(&self.lower(), 0o555, 0o444);
        }
        fn unlock(&self) {
            chmod_all(&self.lower(), 0o755, 0o644);
        }
        /// Every lower path: kind, size, mtime, and a hash of the bytes (files) or the
        /// target (symlinks), so a stray mkdir, rmdir or symlink shows too.
        fn manifest(&self) -> BTreeMap<PathBuf, (char, u64, SystemTime, u64)> {
            let mut out = BTreeMap::new();
            walk(&self.lower(), &mut |p, md| {
                let mut h = DefaultHasher::new();
                let kind = if md.is_dir() {
                    'd'
                } else if md.is_symlink() {
                    h.write(fs::read_link(p).unwrap().as_os_str().as_encoded_bytes());
                    'l'
                } else {
                    h.write(&fs::read(p).unwrap());
                    'f'
                };
                out.insert(
                    p.to_path_buf(),
                    (kind, md.size(), md.modified().unwrap(), h.finish()),
                );
            });
            out
        }
        fn assert_lower_unchanged(&self, before: &BTreeMap<PathBuf, (char, u64, SystemTime, u64)>) {
            assert_eq!(&self.manifest(), before, "lower changed");
        }
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            self.unlock();
        }
    }

    fn walk(p: &Path, f: &mut dyn FnMut(&Path, &fs::Metadata)) {
        let md = fs::symlink_metadata(p).unwrap();
        f(p, &md);
        if md.is_dir() {
            for e in fs::read_dir(p).unwrap() {
                walk(&e.unwrap().path(), f);
            }
        }
    }

    fn chmod_all(root: &Path, dir: u32, file: u32) {
        walk(root, &mut |p, md| {
            let m = if md.is_dir() { dir } else { file };
            if !md.is_symlink() {
                fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
            }
        });
    }

    fn last_event(t: &Tree) -> crate::journal::FsEvent {
        t.journal
            .events_after(0, usize::MAX)
            .unwrap()
            .pop()
            .unwrap()
            .1
    }

    /// `p`'s bytes as a reader of the mount gets them.
    fn bytes(t: &Tree, p: &str) -> Result<Vec<u8>, Errno> {
        let mut v = Vec::new();
        t.open_read(p)?
            .read_to_end(&mut v)
            .map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))?;
        Ok(v)
    }

    fn names(t: &Tree, p: &str) -> Vec<String> {
        t.readdir(p).unwrap().into_iter().map(|(n, _)| n).collect()
    }

    #[test]
    fn pin_hides_later_library_files() {
        let fx = Fx::new();
        let mut t = fx.tree();
        fx.unlock();
        fs::write(fx.lower().join("tv/Show/S01E09.mkv"), b"stack import").unwrap();
        fx.lock();
        let before = fx.manifest();
        assert!(t.lookup(LIB_EP).is_some());
        assert!(t.lookup("/media/tv/Show/S01E09.mkv").is_none());
        assert_eq!(names(&t, "/media/tv/Show"), ["S01E01.mkv"]);
        assert_eq!(names(&t, "/"), ["media", "torrent"]);
        assert_eq!(names(&t, "/media"), ["tv"]);
        assert_eq!(t.pin_library().unwrap(), 0, "pin is idempotent");
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn downloads_are_live() {
        let fx = Fx::new();
        let t = fx.tree();
        fx.unlock();
        fs::write(fx.lower().join("dl/new.mkv"), b"fresh").unwrap();
        fx.lock();
        let before = fx.manifest();
        assert_eq!(t.lookup("/torrent/downloads/new.mkv").unwrap().size, 5);
        assert_eq!(names(&t, "/torrent/downloads"), ["Show.S01E01", "new.mkv"]);
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn link_shares_identity() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        let real = fs::metadata(fx.lower().join("dl/Show.S01E01/ep.mkv")).unwrap();
        let l = t.link(DL_EP, IMPORT).unwrap();
        let s = t.lookup(DL_EP).unwrap();
        let d = t.lookup(IMPORT).unwrap();
        assert_eq!((s.ino, s.uid, s.nlink), (real.ino(), real.uid(), 2));
        assert_eq!((d.ino, d.uid, d.nlink), (s.ino, s.uid, 2));
        assert_eq!(l, d);
        assert_eq!(last_event(&t).op, FsOp::Link);
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn link_target_vanished_keeps_stat() {
        let fx = Fx::new();
        let mut t = fx.tree();
        t.link(DL_EP, IMPORT).unwrap();
        fx.unlock();
        fs::remove_file(fx.lower().join("dl/Show.S01E01/ep.mkv")).unwrap();
        fx.lock();
        let before = fx.manifest();
        assert_eq!(t.lookup(IMPORT).unwrap().size, 22);
        assert_eq!(bytes(&t, IMPORT), Err(libc::EIO));
        assert_eq!(last_event(&t).op, FsOp::VanishedRead);
        // P102: the next read fails the same way and journals nothing.
        assert_eq!(bytes(&t, IMPORT), Err(libc::EIO));
        let events = t.journal.events_after(0, usize::MAX).unwrap();
        let vanished = events.iter().filter(|(_, e)| e.op == FsOp::VanishedRead);
        assert_eq!(vanished.count(), 1);
        // Downloads stay live: the frozen source name goes with its payload.
        assert!(t.lookup(DL_EP).is_none());
        assert!(names(&t, "/torrent/downloads/Show.S01E01").is_empty());
        assert_eq!(t.lookup(IMPORT).unwrap().nlink, 1);
        fx.assert_lower_unchanged(&before);
        // A re-download at the same name is visible and links afresh.
        fx.unlock();
        fs::write(fx.lower().join("dl/Show.S01E01/ep.mkv"), b"re-downloaded").unwrap();
        fx.lock();
        let before = fx.manifest();
        assert_eq!(t.lookup(DL_EP).unwrap().size, 13);
        assert_eq!(t.setattr(IMPORT, SetAttr::default()).unwrap().nlink, 1);
        let again = "/media/tv/Show/S01E03.mkv";
        assert_eq!(t.link(DL_EP, again).unwrap().nlink, 2);
        assert_eq!(t.lookup(DL_EP).unwrap().nlink, 2);
        assert_eq!(t.lookup(IMPORT).unwrap().nlink, 1);
        assert_eq!(bytes(&t, again).unwrap(), b"re-downloaded");
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn reused_lower_ino_is_another_file() {
        let fx = Fx::new();
        let mut t = fx.tree();
        let l0 = t.lookup(LIB_EP).unwrap();
        // The stack upgrades the library file away; a new download gets its inode
        // number (same inode here: rename keeps it, the write changes size and mtime).
        fx.unlock();
        let y_lower = fx.lower().join("dl/y.mkv");
        fs::rename(fx.lower().join("tv/Show/S01E01.mkv"), &y_lower).unwrap();
        fs::write(&y_lower, b"a brand new download").unwrap();
        fs::File::options()
            .write(true)
            .open(&y_lower)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
            .unwrap();
        fx.lock();
        assert_eq!(fs::metadata(&y_lower).unwrap().ino(), l0.ino);
        let before = fx.manifest();
        let y = "/torrent/downloads/y.mkv";
        let y0 = t.lookup(y).unwrap().ino;
        assert_ne!(y0, l0.ino);
        assert_eq!(t.lookup(LIB_EP), Some(l0));
        let d = t.link(y, IMPORT).unwrap();
        assert_eq!((d.ino, d.nlink), (y0, 2));
        assert_eq!(t.lookup(LIB_EP), Some(l0));
        let mode = SetAttr {
            mode: Some(0o600),
            ..SetAttr::default()
        };
        assert_eq!(t.setattr(y, mode).unwrap().ino, y0);
        assert_eq!(t.lookup(LIB_EP), Some(l0));
        assert_eq!(bytes(&t, y).unwrap(), b"a brand new download");
        t.open_write(y).unwrap();
        assert_eq!(t.lookup(LIB_EP), Some(l0));
        assert_eq!(bytes(&t, LIB_EP), Err(libc::EIO));
        drop(t);
        let t = fx.tree();
        assert_eq!(t.lookup(y).unwrap().ino, y0);
        assert_eq!(t.lookup(LIB_EP), Some(l0));
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn seeded_hard_link_keeps_its_ino_after_upgrade() {
        let fx = Fx::new();
        fx.unlock();
        let lib_lower = fx.lower().join("tv/Show/S01E01.mkv");
        fs::hard_link(&lib_lower, fx.lower().join("dl/seed.mkv")).unwrap();
        fx.lock();
        let t = fx.tree();
        let seed = "/torrent/downloads/seed.mkv";
        let ino = t.lookup(LIB_EP).unwrap().ino;
        assert_eq!(t.lookup(seed).unwrap().ino, ino);
        // The stack upgrades the library file; the old torrent keeps seeding.
        fx.unlock();
        fs::remove_file(&lib_lower).unwrap();
        fx.lock();
        let before = fx.manifest();
        assert_eq!(t.lookup(seed).unwrap().ino, ino);
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn pre_epoch_mtime_pins() {
        let fx = Fx::new();
        fx.unlock();
        fs::File::options()
            .write(true)
            .open(fx.lower().join("tv/Show/S01E01.mkv"))
            .unwrap()
            .set_modified(UNIX_EPOCH - Duration::from_secs(86_400))
            .unwrap();
        fx.lock();
        let before = fx.manifest();
        let mut t = fx.tree();
        assert_eq!(t.lookup(LIB_EP).unwrap().mtime, UNIX_EPOCH);
        let old = SetAttr {
            mtime: Some(UNIX_EPOCH - Duration::from_secs(1)),
            ..SetAttr::default()
        };
        assert_eq!(t.setattr(LIB_EP, old).unwrap().mtime, UNIX_EPOCH);
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn scratch_inside_or_around_a_lower_is_refused() {
        let fx = Fx::new();
        fx.unlock();
        let before = fx.manifest();
        let j = || Journal::open(&fx.d.path().join("state/journal.db")).unwrap();
        let inside = fx.lower().join("dl/.shadow/scratch");
        assert!(Tree::open(j(), fx.roots(), inside.clone(), 1, 1).is_err());
        assert!(!fx.lower().join("dl/.shadow").exists());
        assert!(Tree::open(j(), fx.roots(), fx.d.path().to_path_buf(), 1, 1).is_err());
        fx.assert_lower_unchanged(&before);
        fx.lock();
    }

    #[test]
    fn manifest_sees_dirs_and_symlinks() {
        let fx = Fx::new();
        let before = fx.manifest();
        fx.unlock();
        fs::create_dir(fx.lower().join("dl/stray")).unwrap();
        assert_ne!(fx.manifest(), before);
        fs::remove_dir(fx.lower().join("dl/stray")).unwrap();
        std::os::unix::fs::symlink("ep.mkv", fx.lower().join("dl/Show.S01E01/l")).unwrap();
        assert_ne!(fx.manifest(), before);
        fx.lock();
    }

    #[test]
    fn symlink_is_a_journalled_entry() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        let p = "/media/tv/Show/latest.mkv";
        let a = t.symlink(p, Path::new("S01E01.mkv"), (0, 0)).unwrap();
        assert_eq!((a.kind, a.size, a.nlink), (Kind::Symlink, 10, 1));
        assert_ne!(a.ino & SCRATCH_INO, 0);
        let ev = last_event(&t);
        assert_eq!(
            (ev.op, ev.path2.as_deref()),
            (FsOp::Symlink, Some("S01E01.mkv"))
        );
        assert_eq!(t.symlink(p, Path::new("x"), (0, 0)), Err(libc::EEXIST));
        drop(t);
        let t = fx.tree();
        assert_eq!(t.readlink(p).unwrap(), Path::new("S01E01.mkv"));
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn replaced_lower_is_vanished_too() {
        let fx = Fx::new();
        let t = fx.tree();
        fx.unlock();
        let p = fx.lower().join("tv/Show/S01E01.mkv");
        fs::remove_file(&p).unwrap();
        fs::write(&p, b"stack upgrade, other bytes").unwrap();
        fx.lock();
        let before = fx.manifest();
        assert_eq!(t.lookup(LIB_EP).unwrap().size, 20);
        assert_eq!(bytes(&t, LIB_EP), Err(libc::EIO));
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn import_then_delete_source_keeps_library_file() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        t.link(DL_EP, IMPORT).unwrap();
        t.unlink(DL_EP).unwrap();
        assert!(t.lookup(DL_EP).is_none());
        assert_eq!(t.lookup(IMPORT).unwrap().nlink, 1);
        assert_eq!(bytes(&t, IMPORT).unwrap(), b"download payload bytes");
        assert!(names(&t, "/torrent/downloads/Show.S01E01").is_empty());
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn unlink_pinned_is_whiteout() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        t.unlink(LIB_EP).unwrap();
        assert!(t.lookup(LIB_EP).is_none());
        assert_eq!(last_event(&t).op, FsOp::Unlink);
        drop(t);
        assert!(fx.tree().lookup(LIB_EP).is_none());
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn rename_moves_virtual_entry() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        let ino = t.link(DL_EP, IMPORT).unwrap().ino;
        let to = "/media/tv/Show/Show - S01E02.mkv";
        assert_eq!(t.rename(IMPORT, LIB_EP, true), Err(libc::EEXIST));
        t.rename(IMPORT, to, true).unwrap();
        assert!(t.lookup(IMPORT).is_none());
        assert_eq!(t.lookup(to).unwrap().ino, ino);
        assert_eq!(t.lookup(to).unwrap().nlink, 2);
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn rename_live_download_dir_moves_children() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        let ino = t.lookup(DL_EP).unwrap().ino;
        t.rename(
            "/torrent/downloads/Show.S01E01",
            "/torrent/downloads/moved",
            false,
        )
        .unwrap();
        assert!(t.lookup(DL_EP).is_none());
        assert_eq!(
            t.lookup("/torrent/downloads/moved/ep.mkv").unwrap().ino,
            ino
        );
        assert_eq!(names(&t, "/torrent/downloads"), ["moved"]);
        // A new directory at the old name does not resurrect the lower children.
        t.mkdir("/torrent/downloads/Show.S01E01", 0o755, (0, 0))
            .unwrap();
        assert!(names(&t, "/torrent/downloads/Show.S01E01").is_empty());
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn roots_and_outside_are_refused() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        assert_eq!(t.rmdir("/media/tv"), Err(libc::EBUSY));
        assert_eq!(t.mkdir("/media/anime", 0o755, (0, 0)), Err(libc::EPERM));
        assert_eq!(last_event(&t).op, FsOp::Refused);
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn setattr_truncates_in_scratch_and_reaches_links() {
        let fx = Fx::new();
        fx.unlock();
        let big = fs::File::create(fx.lower().join("dl/big.mkv")).unwrap();
        big.set_len(65 << 20).unwrap();
        fs::write(fx.lower().join("dl/small.srt"), vec![b's'; 1024]).unwrap();
        fx.lock();
        let before = fx.manifest();
        let mut t = fx.tree();
        let size = |n| SetAttr {
            size: Some(n),
            ..SetAttr::default()
        };
        let small = "/torrent/downloads/small.srt";
        assert_eq!(t.setattr(small, size(10)).unwrap().size, 10);
        assert_eq!(bytes(&t, small).unwrap(), vec![b's'; 10]);
        // O_TRUNC on a file above the copy-up limit needs no copy, so it is allowed.
        let big = "/torrent/downloads/big.mkv";
        assert_eq!(t.setattr(big, size(0)).unwrap().size, 0);
        assert_eq!(bytes(&t, big).unwrap().len(), 0);
        t.link(DL_EP, IMPORT).unwrap();
        let mode = SetAttr {
            mode: Some(0o600),
            ..SetAttr::default()
        };
        t.setattr(IMPORT, mode).unwrap();
        assert_eq!(t.lookup(DL_EP).unwrap().mode, 0o600);
        assert_eq!(last_event(&t).op, FsOp::Setattr);
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn big_lower_open_write_is_erofs() {
        let fx = Fx::new();
        fx.unlock();
        let big = fs::File::create(fx.lower().join("dl/big.mkv")).unwrap();
        big.set_len(65 << 20).unwrap();
        fs::write(fx.lower().join("dl/small.srt"), vec![b's'; 1024]).unwrap();
        fx.lock();
        let before = fx.manifest();
        let mut t = fx.tree();
        assert_eq!(
            t.open_write("/torrent/downloads/big.mkv").err(),
            Some(libc::EROFS)
        );
        let ev = last_event(&t);
        assert_eq!((ev.op, ev.result.as_str()), (FsOp::Refused, "write EROFS"));
        let p = "/torrent/downloads/small.srt";
        let mut scratch = t.open_write(p).unwrap();
        let mut got = Vec::new();
        scratch.read_to_end(&mut got).unwrap();
        assert_eq!(got, vec![b's'; 1024]);
        t.note_write(p, 2048, false).unwrap();
        scratch.set_len(2048).unwrap();
        assert_eq!(bytes(&t, p).unwrap().len(), 2048);
        assert_eq!(t.lookup(p).unwrap().size, 2048);
        fx.assert_lower_unchanged(&before);
    }

    #[test]
    fn scratch_cap_refuses_with_not_exercised() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.open(10, 64 << 20);
        t.pin_library().unwrap();
        let p = "/media/tv/Show/S01E01.en.srt";
        t.create(p, 0o644, (0, 0)).unwrap();
        assert_eq!(t.note_write(p, 11, false), Err(libc::ENOSPC));
        let ev = last_event(&t);
        assert_eq!(
            (ev.op, ev.result.as_str()),
            (FsOp::Refused, "not_exercised")
        );
        t.note_write(p, 10, false).unwrap();
        fx.assert_lower_unchanged(&before);
    }

    /// The caller owns what it creates, in one journalled event; under a setgid
    /// directory the group is the directory's, and a new dir stays setgid.
    #[test]
    fn new_entries_take_the_caller_and_a_setgid_group() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        let me = (1000, 1001);
        let f = t.create("/media/tv/Show/a.srt", 0o644, me).unwrap();
        assert_eq!((f.uid, f.gid), me);
        let season = "/media/tv/Show/Season 01";
        let d = t.mkdir(season, 0o755, me).unwrap();
        assert_eq!((d.uid, d.gid, d.mode), (1000, 1001, 0o755));
        let set = SetAttr {
            mode: Some(0o2775),
            gid: Some(50),
            caller: Some((0, 0)),
            ..SetAttr::default()
        };
        t.setattr(season, set).unwrap();
        let f = t
            .create("/media/tv/Show/Season 01/x.srt", 0o644, me)
            .unwrap();
        assert_eq!((f.uid, f.gid, f.mode), (1000, 50, 0o644));
        let d = t
            .mkdir("/media/tv/Show/Season 01/Extras", 0o755, me)
            .unwrap();
        assert_eq!((d.uid, d.gid, d.mode), (1000, 50, 0o2755));
        let l = t
            .symlink("/media/tv/Show/Season 01/l", Path::new("x.srt"), me)
            .unwrap();
        assert_eq!((l.uid, l.gid), (1000, 50));
        let ops: Vec<FsOp> = t
            .journal
            .events_after(0, usize::MAX)
            .unwrap()
            .into_iter()
            .map(|(_, e)| e.op)
            .collect();
        use FsOp::*;
        assert_eq!(ops, [Create, Mkdir, Setattr, Create, Mkdir, Symlink]);
        fx.assert_lower_unchanged(&before);
    }

    /// Nothing the shadow makes is setuid; setgid stays only for a requester in the
    /// owning group (or root), also for a file born under a setgid directory, and a
    /// mode change cannot add either bit past that rule.
    #[test]
    fn new_entries_and_chmod_never_gain_setuid_or_a_foreign_setgid() {
        let fx = Fx::new();
        let mut t = fx.tree();
        let me = (1000, 1000);
        let f = t.create("/media/tv/Show/a", 0o6755, me).unwrap();
        assert_eq!((f.gid, f.mode), (1000, 0o2755), "own group keeps setgid");
        let d = t.mkdir("/media/tv/Show/sg", 0o755, me).unwrap();
        assert_eq!(d.mode, 0o755);
        let root_sg = SetAttr {
            mode: Some(0o2777),
            gid: Some(50),
            caller: Some((0, 0)),
            ..SetAttr::default()
        };
        assert_eq!(
            t.setattr("/media/tv/Show/sg", root_sg).unwrap().mode,
            0o2777
        );
        // Under a setgid dir of group 50 the file is group 50: a caller outside it loses setgid.
        let f = t.create("/media/tv/Show/sg/x", 0o2644, me).unwrap();
        assert_eq!((f.gid, f.mode), (50, 0o644));
        let f = t.create("/media/tv/Show/sg/y", 0o6644, (0, 0)).unwrap();
        assert_eq!(
            (f.gid, f.mode),
            (50, 0o2644),
            "root keeps setgid, never setuid"
        );
        let d = t.mkdir("/media/tv/Show/sg/d", 0o755, me).unwrap();
        assert_eq!(d.mode, 0o2755, "a new dir inherits setgid");

        let chmod = |mode, caller| SetAttr {
            mode: Some(mode),
            caller,
            ..SetAttr::default()
        };
        let a = t
            .setattr("/media/tv/Show/a", chmod(0o4755, Some(me)))
            .unwrap();
        assert_eq!(a.mode, 0o755, "setuid is never set");
        let a = t
            .setattr("/media/tv/Show/sg/x", chmod(0o2644, Some(me)))
            .unwrap();
        assert_eq!(a.mode, 0o644, "setgid on a group-50 file by a non-member");
        let a = t.setattr("/media/tv/Show/a", chmod(0o2755, None)).unwrap();
        assert_eq!(a.mode, 0o755, "an unknown caller is not privileged");
        let a = t
            .setattr("/media/tv/Show/a", chmod(0o2755, Some(me)))
            .unwrap();
        assert_eq!(a.mode, 0o2755);
        // A chown by anyone but root drops setgid, as the kernel would.
        let own = SetAttr {
            uid: Some(1000),
            caller: Some(me),
            ..SetAttr::default()
        };
        assert_eq!(t.setattr("/media/tv/Show/a", own).unwrap().mode, 0o755);
    }

    /// FUSE_HANDLE_KILLPRIV_V2 leaves clearing setgid to the filesystem: a setattr
    /// (truncate) or a write carrying the kill flag clears it.
    #[test]
    fn kill_suid_gid_clears_setgid_on_setattr_and_write() {
        let fx = Fx::new();
        let mut t = fx.tree();
        let p = "/media/tv/Show/a";
        assert_eq!(t.create(p, 0o2755, (0, 0)).unwrap().mode, 0o2755);
        t.open_write(p).unwrap();
        t.note_write(p, 4, false).unwrap();
        assert_eq!(t.lookup(p).unwrap().mode, 0o2755);
        t.note_write(p, 8, true).unwrap();
        assert_eq!(t.lookup(p).unwrap().mode, 0o755);

        let q = "/media/tv/Show/b";
        t.create(q, 0o2755, (0, 0)).unwrap();
        let trunc = SetAttr {
            size: Some(0),
            kill_suid_gid: true,
            caller: Some((1000, 1000)),
            ..SetAttr::default()
        };
        assert_eq!(t.setattr(q, trunc).unwrap().mode, 0o755);
    }

    /// qBittorrent swaps a live downloads directory for a symlink (here to a directory of
    /// secrets) after Scryer looked the file up or imported it, or the stack swaps a
    /// library directory: neither a read nor a copy-up follows any of them, and no byte
    /// of a target reaches the shadow.
    #[test]
    fn a_lower_swapped_for_a_symlink_is_never_followed() {
        let fx = Fx::new();
        let mut t = fx.tree();
        assert!(t.lookup(DL_EP).is_some());
        // Imported: a library name pinned to the payload's identity.
        t.link(DL_EP, IMPORT).unwrap();
        fx.unlock();
        let low = fx.lower();
        let secret = fx.d.path().join("secret");
        fs::create_dir_all(secret.join("Show.S01E01")).unwrap();
        fs::write(secret.join("Show.S01E01/ep.mkv"), b"SECRET SECRET SECRETS!").unwrap();
        fs::rename(low.join("dl/Show.S01E01"), fx.d.path().join("old")).unwrap();
        std::os::unix::fs::symlink(secret.join("Show.S01E01"), low.join("dl/Show.S01E01")).unwrap();
        fs::rename(low.join("tv/Show"), low.join("tv/Show.real")).unwrap();
        std::os::unix::fs::symlink("Show.real", low.join("tv/Show")).unwrap();

        let leaked =
            |r: &Result<Vec<u8>, Errno>| r.as_ref().is_ok_and(|b| b.starts_with(b"SECRET"));
        let live = bytes(&t, DL_EP);
        assert!(!leaked(&live) && live.is_err(), "live read: {live:?}");
        assert_eq!(
            bytes(&t, IMPORT),
            Err(libc::EIO),
            "imported read through a symlinked dir"
        );
        assert_eq!(last_event(&t).op, FsOp::VanishedRead);
        assert_eq!(
            bytes(&t, LIB_EP),
            Err(libc::EIO),
            "pinned read through a symlinked dir"
        );
        for p in [DL_EP, IMPORT, LIB_EP] {
            match t.open_write(p) {
                Ok(mut f) => {
                    let mut got = Vec::new();
                    f.read_to_end(&mut got).unwrap();
                    panic!(
                        "copy-up of {p} succeeded: {:?}",
                        String::from_utf8_lossy(&got)
                    );
                }
                Err(e) => assert!(e == libc::EIO || e == libc::ENOENT, "{p}: {e}"),
            }
        }
        // The swapped name shows as what it now is, a symlink: never listed as a dir.
        let listing = t.readdir("/torrent/downloads/Show.S01E01");
        assert_eq!(listing.err(), Some(libc::ENOTDIR));
    }

    #[test]
    fn state_survives_reopen() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        t.link(DL_EP, IMPORT).unwrap();
        t.create("/media/tv/Show/S01E02.en.srt", 0o644, (0, 0))
            .unwrap();
        drop(t);
        let mut t = fx.tree();
        assert_eq!(t.pin_library().unwrap(), 0);
        assert_eq!(t.lookup(IMPORT).unwrap().nlink, 2);
        let srt = t.lookup("/media/tv/Show/S01E02.en.srt").unwrap();
        assert_ne!(srt.ino & SCRATCH_INO, 0);
        assert_eq!(
            names(&t, "/media/tv/Show"),
            ["S01E01.mkv", "S01E02.en.srt", "S01E02.mkv"]
        );
        fx.assert_lower_unchanged(&before);
    }

    /// Every scratch write lands in a fresh file of ours: whatever sits at the next
    /// scratch id (a crash's orphan, a planted symlink or hard link) is never written
    /// through, and an existing scratch file swapped for a symlink is not truncated.
    #[test]
    fn scratch_writes_never_follow_a_planted_link() {
        let fx = Fx::new();
        let before = fx.manifest();
        let mut t = fx.tree();
        let scratch = fx.d.path().join("state/scratch");
        let victim = fx.d.path().join("victim");
        fs::write(&victim, b"victim bytes").unwrap();
        let plant = |t: &Tree, hard: bool| {
            let at = scratch.join(t.next_id.to_string());
            if hard {
                fs::hard_link(&victim, &at).unwrap();
            } else {
                std::os::unix::fs::symlink(&victim, &at).unwrap();
            }
        };
        let size = |n| SetAttr {
            size: Some(n),
            ..SetAttr::default()
        };

        plant(&t, false);
        t.open_write(LIB_EP).unwrap();
        assert_eq!(bytes(&t, LIB_EP).unwrap(), b"pinned library bytes");
        plant(&t, true);
        let new = "/media/tv/Show/S01E01.en.srt";
        t.create(new, 0o644, (0, 0)).unwrap();
        assert_eq!(bytes(&t, new).unwrap(), b"");
        plant(&t, false);
        t.setattr(DL_EP, size(0)).unwrap();
        assert_eq!(bytes(&t, DL_EP).unwrap(), b"");
        assert_eq!(fs::read(&victim).unwrap(), b"victim bytes");

        let Some(StoredEntry::Scratch { id, .. }) = t.entries.get(new).cloned() else {
            panic!("{new} is not a scratch file");
        };
        fs::remove_file(scratch.join(id.to_string())).unwrap();
        std::os::unix::fs::symlink(&victim, scratch.join(id.to_string())).unwrap();
        assert!(t.setattr(new, size(3)).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"victim bytes");
        fx.assert_lower_unchanged(&before);
    }
}
