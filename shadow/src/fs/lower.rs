//! The lower trees reached without following a path. Every lookup starts at a
//! directory fd taken once per root at startup, follows no symlink in any component
//! and stays on the root's device, so a name qBittorrent swaps for a symlink under a
//! live downloads directory leads nowhere (ELOOP). A file is served through the fd
//! whose identity was checked, never reopened by path. Linux resolves with `openat2`
//! (RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_XDEV); elsewhere, or on a
//! kernel without it, one `openat(O_NOFOLLOW)` per component.

use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use libc::c_int;

pub struct Lowers(Vec<(PathBuf, OwnedFd, u64)>);

fn os_err(e: c_int) -> io::Error {
    io::Error::from_raw_os_error(e)
}

fn cvt(r: c_int) -> io::Result<c_int> {
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

fn cstr(s: &OsStr) -> io::Result<CString> {
    CString::new(s.as_bytes()).map_err(|_| os_err(libc::EINVAL))
}

fn fstat(fd: &OwnedFd) -> io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    cvt(unsafe { libc::fstat(fd.as_raw_fd(), &mut st) })?;
    Ok(st)
}

/// `name` in `dir`, never through a symlink.
fn openat(dir: &OwnedFd, name: &OsStr, flags: c_int) -> io::Result<OwnedFd> {
    let c = cstr(name)?;
    let flags = flags | libc::O_CLOEXEC | libc::O_NOFOLLOW;
    let fd = cvt(unsafe { libc::openat(dir.as_raw_fd(), c.as_ptr(), flags) })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(target_os = "linux")]
fn openat2_beneath(root: &OwnedFd, rel: &Path, flags: c_int) -> io::Result<OwnedFd> {
    let c = cstr(rel.as_os_str())?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (flags | libc::O_CLOEXEC | libc::O_NOFOLLOW) as u64;
    how.resolve = libc::RESOLVE_BENEATH
        | libc::RESOLVE_NO_SYMLINKS
        | libc::RESOLVE_NO_MAGICLINKS
        | libc::RESOLVE_NO_XDEV;
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            root.as_raw_fd(),
            c.as_ptr(),
            &how as *const libc::open_how,
            std::mem::size_of::<libc::open_how>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd as c_int) })
}

fn is(st: &libc::stat, kind: libc::mode_t) -> bool {
    st.st_mode & libc::S_IFMT == kind
}

impl Lowers {
    /// Pins each root directory (the root path itself may be reached through a symlink:
    /// it is the operator's, not the stack's).
    pub fn open<'a>(roots: impl IntoIterator<Item = &'a Path>) -> io::Result<Lowers> {
        let mut v = Vec::new();
        for r in roots {
            let c = cstr(r.as_os_str())?;
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
            let fd = unsafe { OwnedFd::from_raw_fd(cvt(libc::open(c.as_ptr(), flags))?) };
            let dev = fstat(&fd)?.st_dev as u64;
            v.push((r.to_path_buf(), fd, dev));
        }
        Ok(Lowers(v))
    }

    /// The root holding `p`, its device, and `p`'s plain names below it.
    fn locate<'p>(&self, p: &'p Path) -> io::Result<(&OwnedFd, u64, Vec<&'p OsStr>)> {
        let (root, fd, dev) = self
            .0
            .iter()
            .filter(|(r, ..)| p.starts_with(r))
            .max_by_key(|(r, ..)| r.as_os_str().len())
            .ok_or_else(|| os_err(libc::EXDEV))?;
        let names = p
            .strip_prefix(root)
            .map_err(|_| os_err(libc::EXDEV))?
            .components()
            .map(|c| match c {
                Component::Normal(n) => Ok(n),
                _ => Err(os_err(libc::EINVAL)),
            })
            .collect::<io::Result<_>>()?;
        Ok((fd, *dev, names))
    }

    /// The directory `names` leads to below `root`.
    fn dir(root: &OwnedFd, dev: u64, names: &[&OsStr]) -> io::Result<OwnedFd> {
        let flags = libc::O_RDONLY | libc::O_DIRECTORY;
        #[cfg(target_os = "linux")]
        if !names.is_empty() {
            match openat2_beneath(root, &names.iter().collect::<PathBuf>(), flags) {
                Err(e) if e.raw_os_error() == Some(libc::ENOSYS) => {}
                r => return r,
            }
        }
        let mut fd = openat(root, OsStr::new("."), flags)?;
        for n in names {
            fd = openat(&fd, n, flags)?;
            if fstat(&fd)?.st_dev as u64 != dev {
                return Err(os_err(libc::EXDEV));
            }
        }
        Ok(fd)
    }

    /// The directory holding `p`'s last name, that name (`None` for a root itself),
    /// and the root's device.
    fn parent<'p>(&self, p: &'p Path) -> io::Result<(OwnedFd, Option<&'p OsStr>, u64)> {
        let (root, dev, names) = self.locate(p)?;
        match names.split_last() {
            Some((name, dirs)) => Ok((Self::dir(root, dev, dirs)?, Some(*name), dev)),
            None => Ok((Self::dir(root, dev, &[])?, None, dev)),
        }
    }

    /// `lstat(p)`.
    pub fn lstat(&self, p: &Path) -> io::Result<libc::stat> {
        let (d, name, _) = self.parent(p)?;
        let Some(name) = name else {
            return fstat(&d);
        };
        let c = cstr(name)?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let flags = libc::AT_SYMLINK_NOFOLLOW;
        cvt(unsafe { libc::fstatat(d.as_raw_fd(), c.as_ptr(), &mut st, flags) })?;
        Ok(st)
    }

    pub fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
        let (d, name, _) = self.parent(p)?;
        let c = cstr(name.ok_or_else(|| os_err(libc::EINVAL))?)?;
        let mut buf = vec![0u8; libc::PATH_MAX as usize + 1];
        let n = unsafe {
            libc::readlinkat(
                d.as_raw_fd(),
                c.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        buf.truncate(n as usize);
        Ok(PathBuf::from(OsString::from_vec(buf)))
    }

    /// The names in directory `p` (without `.` and `..`).
    pub fn read_dir(&self, p: &Path) -> io::Result<Vec<OsString>> {
        let (root, dev, names) = self.locate(p)?;
        let d = Self::dir(root, dev, &names)?;
        let dirp = unsafe { libc::fdopendir(d.as_raw_fd()) };
        if dirp.is_null() {
            return Err(io::Error::last_os_error());
        }
        // The stream owns the fd now; closedir closes it.
        std::mem::forget(d);
        let mut out = Vec::new();
        // ponytail: a readdir error ends the listing like its end does (errno unchecked).
        loop {
            let ent = unsafe { libc::readdir(dirp) };
            if ent.is_null() {
                break;
            }
            let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) }.to_bytes();
            if name != b"." && name != b".." {
                out.push(OsString::from_vec(name.to_vec()));
            }
        }
        unsafe { libc::closedir(dirp) };
        Ok(out)
    }

    /// `p` opened read-only, only if it is a regular file on the root's device; with its
    /// `fstat`, for the caller to compare with the identity it recorded.
    pub fn open_file(&self, p: &Path) -> io::Result<(File, libc::stat)> {
        let (d, name, dev) = self.parent(p)?;
        // O_NONBLOCK: a FIFO swapped in must not hang the single FUSE thread.
        let name = name.ok_or_else(|| os_err(libc::EISDIR))?;
        let fd = openat(&d, name, libc::O_RDONLY | libc::O_NONBLOCK)?;
        let st = fstat(&fd)?;
        if !is(&st, libc::S_IFREG) || st.st_dev as u64 != dev {
            return Err(os_err(libc::EIO));
        }
        Ok((File::from(fd), st))
    }
}

/// The kind a lower `stat` shows in the tree.
pub fn is_dir(st: &libc::stat) -> bool {
    is(st, libc::S_IFDIR)
}

pub fn is_symlink(st: &libc::stat) -> bool {
    is(st, libc::S_IFLNK)
}
