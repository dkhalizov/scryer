//! shadowfs under a real kernel: the binary mounts over lowers bound read-only, and
//! every test drives it through plain std::fs calls, as Scryer would. Linux, root,
//! /dev/fuse: run in Docker (see the plan, Task 3).
#![cfg(all(target_os = "linux", feature = "fuse-it"))]

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::ffi::CString;
use std::fs;
use std::hash::Hasher;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

const LIB: &[u8] = b"pinned library bytes";
const PAYLOAD: &[u8] = b"download payload bytes";
const DL_EP: &str = "torrent/downloads/Show.S01E02/ep.mkv";
const IMPORT: &str = "media/tv/Show/S01E02.mkv";
const EVENTS_TOKEN: &str = "fuse-it-events-token";

type Manifest = BTreeMap<PathBuf, (char, u64, SystemTime, u64)>;

struct Shadow {
    d: tempfile::TempDir,
    child: Child,
    _stdout: BufReader<ChildStdout>,
    addr: String,
}

impl Shadow {
    fn start() -> Shadow {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        fs::create_dir_all(src.join("tv/Show")).unwrap();
        fs::create_dir_all(src.join("movies/Film (2020)")).unwrap();
        fs::create_dir_all(src.join("dl/Show.S01E02")).unwrap();
        fs::write(src.join("tv/Show/S01E01.mkv"), LIB).unwrap();
        // An unprivileged caller must reach the mount and may write in the show dir.
        fs::set_permissions(d.path(), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(src.join("tv/Show"), fs::Permissions::from_mode(0o777)).unwrap();
        fs::write(src.join("movies/Film (2020)/Film.mkv"), LIB).unwrap();
        fs::write(src.join("dl/Show.S01E02/ep.mkv"), PAYLOAD).unwrap();
        // Sparse: only the size matters to the copy-up limit.
        fs::File::create(src.join("dl/big.mkv"))
            .unwrap()
            .set_len(65 << 20)
            .unwrap();
        let ro = d.path().join("ro");
        fs::create_dir(&ro).unwrap();
        run(
            "mount",
            &["--bind".as_ref(), src.as_os_str(), ro.as_os_str()],
        );
        run(
            "mount",
            &["-o".as_ref(), "remount,bind,ro".as_ref(), ro.as_os_str()],
        );
        fs::create_dir(d.path().join("mnt")).unwrap();
        let (child, stdout, addr) = spawn(d.path());
        Shadow {
            d,
            child,
            _stdout: stdout,
            addr,
        }
    }

    /// Starts the binary again on the same lowers, mount and state.
    fn respawn(&mut self) {
        (self.child, self._stdout, self.addr) = spawn(self.d.path());
    }

    /// Writable original behind the read-only bind (what the stack can change).
    fn src(&self) -> PathBuf {
        self.d.path().join("src")
    }

    fn v(&self, rel: &str) -> PathBuf {
        self.d.path().join("mnt").join(rel)
    }

    fn manifest(&self) -> Manifest {
        let mut out = BTreeMap::new();
        walk(&self.src(), &mut out);
        out
    }

    fn assert_lower_unchanged(&self, before: &Manifest) {
        assert_eq!(&self.manifest(), before, "lower changed");
    }

    fn events(&self) -> Vec<serde_json::Value> {
        let mut c = TcpStream::connect(&self.addr).unwrap();
        let req = format!(
            "GET /events?after=0&limit=1000 HTTP/1.0\r\nHost: t\r\nAuthorization: Bearer {EVENTS_TOKEN}\r\n\r\n"
        );
        c.write_all(req.as_bytes()).unwrap();
        let mut res = String::new();
        c.read_to_string(&mut res).unwrap();
        let body = res.split_once("\r\n\r\n").unwrap().1;
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        v.as_array()
            .unwrap()
            .iter()
            .map(|e| e["event"].clone())
            .collect()
    }

    fn ops(&self) -> Vec<String> {
        self.events()
            .iter()
            .map(|e| e["op"].as_str().unwrap().to_string())
            .collect()
    }
}

impl Drop for Shadow {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                let _ = self.child.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        for m in ["mnt", "ro"] {
            let _ = Command::new("umount")
                .arg("-l")
                .arg(self.d.path().join(m))
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// Runs `scryer-shadow fs` over `<d>/ro`, mounted at `<d>/mnt`, and waits for the mount.
fn spawn(d: &Path) -> (Child, BufReader<ChildStdout>, String) {
    let (ro, mnt) = (d.join("ro"), d.join("mnt"));
    let mut child = Command::new(env!("CARGO_BIN_EXE_scryer-shadow"))
        .arg("fs")
        .arg("--mount")
        .arg(&mnt)
        .arg("--library")
        .arg(format!("tv={}", ro.join("tv").display()))
        .arg("--library")
        .arg(format!("movies={}", ro.join("movies").display()))
        .arg("--downloads")
        .arg(ro.join("dl"))
        .arg("--state")
        .arg(d.join("state"))
        .args(["--scratch-cap-bytes", "1073741824"])
        .args(["--copyup-limit-bytes", "67108864"])
        .args(["--listen", "127.0.0.1:0"])
        .env("SHADOW_EVENTS_TOKEN", EVENTS_TOKEN)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let addr = line
        .trim()
        .strip_prefix("events listening on ")
        .unwrap_or_else(|| panic!("unexpected first line {line:?}"))
        .to_string();
    let parent = fs::metadata(d).unwrap().dev();
    let deadline = Instant::now() + Duration::from_secs(10);
    while fs::metadata(&mnt).map_or(true, |m| m.dev() == parent) {
        assert!(Instant::now() < deadline, "shadowfs did not mount");
        std::thread::sleep(Duration::from_millis(50));
    }
    (child, stdout, addr)
}

fn run(cmd: &str, args: &[&std::ffi::OsStr]) {
    let st = Command::new(cmd).args(args).status().unwrap();
    assert!(st.success(), "{cmd} {args:?} failed");
}

fn walk(p: &Path, out: &mut Manifest) {
    let md = fs::symlink_metadata(p).unwrap();
    let mut h = DefaultHasher::new();
    let kind = if md.is_dir() {
        'd'
    } else if md.is_symlink() {
        h.write(fs::read_link(p).unwrap().as_os_str().as_bytes());
        'l'
    } else {
        h.write(&fs::read(p).unwrap());
        'f'
    };
    out.insert(
        p.to_path_buf(),
        (kind, md.size(), md.modified().unwrap(), h.finish()),
    );
    if md.is_dir() {
        for de in fs::read_dir(p).unwrap() {
            walk(&de.unwrap().path(), out);
        }
    }
}

fn names(p: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(p)
        .unwrap()
        .map(|d| d.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

fn statvfs(p: &Path) -> libc::statvfs {
    let c = CString::new(p.as_os_str().as_bytes()).unwrap();
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::statvfs(c.as_ptr(), &mut s) }, 0);
    s
}

/// Scryer's import: the link must verify (same dev and ino; `ensure_same_source`
/// also wants the source's len, mtime, dev, ino and uid unmoved), then the payload
/// is removed and the library file lives on.
#[test]
fn fuse_link_keeps_identity() {
    let s = Shadow::start();
    let before = s.manifest();
    let (src, dst) = (s.v(DL_EP), s.v(IMPORT));
    let m0 = fs::metadata(&src).unwrap();
    fs::hard_link(&src, &dst).unwrap();
    let (a, b) = (fs::metadata(&src).unwrap(), fs::metadata(&dst).unwrap());
    assert_eq!((a.dev(), a.ino(), a.uid()), (b.dev(), b.ino(), b.uid()));
    assert!(
        a.nlink() >= 2 && b.nlink() >= 2,
        "{} {}",
        a.nlink(),
        b.nlink()
    );
    let fp = |m: &fs::Metadata| (m.len(), m.modified().unwrap(), m.dev(), m.ino(), m.uid());
    assert_eq!(fp(&m0), fp(&a), "source changed under the link");
    assert_eq!(fs::read(&dst).unwrap(), PAYLOAD);
    assert_eq!(
        fs::metadata(s.v("media/tv")).unwrap().dev(),
        fs::metadata(s.v("torrent/downloads")).unwrap().dev(),
        "library and downloads must be one device"
    );

    fs::remove_file(&src).unwrap();
    assert!(!src.exists());
    let c = fs::metadata(&dst).unwrap();
    assert_eq!((c.ino(), c.len()), (b.ino(), b.len()));
    assert_eq!(fs::read(&dst).unwrap(), PAYLOAD);
    assert_eq!(s.ops(), ["link", "unlink"]);
    s.assert_lower_unchanged(&before);
}

#[test]
fn fuse_rename_unlink_mkdir() {
    let s = Shadow::start();
    let before = s.manifest();
    let season = s.v("media/tv/Show/Season 01");
    fs::create_dir(&season).unwrap();
    let moved = season.join("S01E01.mkv");
    fs::rename(s.v("media/tv/Show/S01E01.mkv"), &moved).unwrap();
    assert!(!s.v("media/tv/Show/S01E01.mkv").exists());
    assert_eq!(fs::read(&moved).unwrap(), LIB);
    assert_eq!(names(&s.v("media/tv/Show")), ["Season 01"]);
    fs::remove_file(&moved).unwrap();
    assert!(names(&season).is_empty());
    fs::remove_dir(&season).unwrap();
    assert!(names(&s.v("media/tv/Show")).is_empty());
    assert_eq!(s.ops(), ["mkdir", "rename", "unlink", "rmdir"]);
    s.assert_lower_unchanged(&before);
}

/// Scryer's import wants `statvfs` free space >= size + 500MB: the numbers are the
/// downloads lower's.
#[test]
fn fuse_statfs_is_lower() {
    let s = Shadow::start();
    let before = s.manifest();
    let (a, b) = (statvfs(&s.v("")), statvfs(&s.d.path().join("ro/dl")));
    assert_eq!(
        (a.f_blocks, a.f_frsize, a.f_bsize),
        (b.f_blocks, b.f_frsize, b.f_bsize)
    );
    assert!(a.f_bavail > 0);
    s.assert_lower_unchanged(&before);
}

#[test]
fn fuse_big_write_open_is_erofs() {
    let s = Shadow::start();
    let before = s.manifest();
    let err = fs::OpenOptions::new()
        .write(true)
        .open(s.v("torrent/downloads/big.mkv"))
        .unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::EROFS));
    let ev = s.events();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["op"], "refused");
    assert_eq!(ev[0]["result"], "write EROFS");
    s.assert_lower_unchanged(&before);
}

/// New small files (subtitles) and rewrites of small lower files land in scratch.
#[test]
fn fuse_small_srt_write_lands_in_scratch() {
    let s = Shadow::start();
    let before = s.manifest();
    let srt = s.v("media/tv/Show/S01E01.en.srt");
    let body = b"1\n00:00:01,000 --> 00:00:02,000\nhi\n";
    fs::write(&srt, body).unwrap();
    assert_eq!(fs::read(&srt).unwrap(), body);
    assert_eq!(fs::metadata(&srt).unwrap().len(), body.len() as u64);
    assert!(!s.src().join("tv/Show/S01E01.en.srt").exists());

    // A rewrite of a small lower file: an O_TRUNC open (no copy-up), then a write.
    let lib = s.v("media/tv/Show/S01E01.mkv");
    fs::write(&lib, b"rewritten").unwrap();
    assert_eq!(fs::read(&lib).unwrap(), b"rewritten");
    assert!(s.ops().contains(&"create".to_string()));
    s.assert_lower_unchanged(&before);
}

/// The stack removes a payload a Scryer import links to: stat keeps the pinned
/// metadata, a read is EIO and journalled.
#[test]
fn fuse_vanished_read_is_eio() {
    let s = Shadow::start();
    let dst = s.v(IMPORT);
    fs::hard_link(s.v(DL_EP), &dst).unwrap();
    fs::remove_file(s.src().join("dl/Show.S01E02/ep.mkv")).unwrap();
    let before = s.manifest();

    assert_eq!(fs::metadata(&dst).unwrap().len(), PAYLOAD.len() as u64);
    assert_eq!(fs::read(&dst).unwrap_err().raw_os_error(), Some(libc::EIO));
    assert!(
        !s.v(DL_EP).exists(),
        "a live downloads name follows its lower"
    );
    let ev = s.events();
    let last = ev.last().unwrap();
    assert_eq!(last["op"], "vanished_read");
    assert_eq!(last["path"], "/media/tv/Show/S01E02.mkv");
    s.assert_lower_unchanged(&before);
}

/// Scryer runs unprivileged: allow_other lets it in, and what it creates is its own.
#[test]
fn fuse_unprivileged_caller_reads_and_owns_new_files() {
    let s = Shadow::start();
    let before = s.manifest();
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap();
    let line = mounts
        .lines()
        .find(|l| l.contains(s.v("").to_str().unwrap().trim_end_matches('/')))
        .expect("mount line");
    assert!(line.starts_with("shadowfs "), "{line}");
    for opt in [
        "default_permissions",
        "allow_other",
        "nosuid",
        "nodev",
        "noexec",
    ] {
        assert!(line.contains(opt), "{opt} missing: {line}");
    }

    let as_user = |cmd: &str, arg: &Path| {
        Command::new(cmd)
            .arg(arg)
            .uid(1000)
            .gid(1000)
            .output()
            .unwrap()
    };
    let cat = as_user("cat", &s.v("media/tv/Show/S01E01.mkv"));
    assert!(
        cat.status.success(),
        "{}",
        String::from_utf8_lossy(&cat.stderr)
    );
    assert_eq!(cat.stdout, LIB);
    // Created as the caller from the start: one event each, no chown on top.
    let new = s.v("media/tv/Show/S01E01.en.srt");
    let sh = Command::new("sh")
        .args(["-c", ": > \"$0\" && mkdir \"$1\""])
        .arg(&new)
        .arg(s.v("media/tv/Show/Season 01"))
        .uid(1000)
        .gid(1000)
        .output()
        .unwrap();
    assert!(
        sh.status.success(),
        "{}",
        String::from_utf8_lossy(&sh.stderr)
    );
    assert_eq!(s.ops(), ["create", "mkdir"]);
    for p in [&new, &s.v("media/tv/Show/Season 01")] {
        let md = fs::metadata(p).unwrap();
        assert_eq!((md.uid(), md.gid()), (1000, 1000));
    }
    // The owner may set times on it (touch on an existing file).
    let touch = as_user("touch", &new);
    assert!(
        touch.status.success(),
        "{}",
        String::from_utf8_lossy(&touch.stderr)
    );
    assert!(!s.src().join("tv/Show/S01E01.en.srt").exists());
    s.assert_lower_unchanged(&before);
}

/// qBittorrent swaps an imported payload's directory for a symlink, the stack a library
/// directory: shadowfs opens lowers beneath pinned root fds without following any
/// symlink, so reads and copy-ups give EIO and never the target's bytes.
#[test]
fn fuse_lower_dir_swapped_for_a_symlink_is_not_followed() {
    let s = Shadow::start();
    fs::hard_link(s.v(DL_EP), s.v(IMPORT)).unwrap();
    let lib = s.v("media/tv/Show/S01E01.mkv");
    assert_eq!(fs::read(&lib).unwrap(), LIB);
    let secret = s.d.path().join("secret");
    fs::create_dir(&secret).unwrap();
    fs::write(secret.join("ep.mkv"), b"SECRET bytes, not the payload").unwrap();
    fs::write(secret.join("S01E01.mkv"), b"SECRET library").unwrap();
    for (dir, to) in [("dl/Show.S01E02", &secret), ("tv/Show", &secret)] {
        let at = s.src().join(dir);
        fs::rename(&at, s.d.path().join(dir.replace('/', "-"))).unwrap();
        std::os::unix::fs::symlink(to, &at).unwrap();
    }
    for p in [s.v(IMPORT), lib] {
        match fs::read(&p) {
            Ok(b) => panic!("{} read {:?}", p.display(), String::from_utf8_lossy(&b)),
            Err(e) => assert_eq!(e.raw_os_error(), Some(libc::EIO), "{}", p.display()),
        }
        let w = fs::OpenOptions::new().append(true).open(&p);
        assert_eq!(
            w.err().and_then(|e| e.raw_os_error()),
            Some(libc::EIO),
            "{}",
            p.display()
        );
    }
    assert!(s.ops().iter().any(|o| o == "vanished_read"));
}

/// Nothing on the mount is setuid, even for root; a write by a caller outside the
/// file's group clears its setgid (the kill flag the kernel hands to shadowfs).
#[test]
fn fuse_setuid_never_sticks_and_a_foreign_write_drops_setgid() {
    let s = Shadow::start();
    let before = s.manifest();
    let f = s.v("media/tv/Show/tool");
    fs::write(&f, b"x").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o6777)).unwrap();
    assert_eq!(fs::metadata(&f).unwrap().mode() & 0o7777, 0o2777);
    let out = Command::new("sh")
        .args(["-c", "printf y >> \"$0\""])
        .arg(&f)
        .uid(1000)
        .gid(1000)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(&f).unwrap(), b"xy");
    assert_eq!(fs::metadata(&f).unwrap().mode() & 0o7777, 0o777);
    s.assert_lower_unchanged(&before);
}

/// An open handle keeps working after its name moves (rename) and after the name
/// it was opened under is gone while a hard link remains.
#[test]
fn fuse_handle_follows_rename_and_link() {
    let s = Shadow::start();
    let before = s.manifest();
    let (a, b, c) = (
        s.v("media/tv/Show/a.srt"),
        s.v("media/tv/Show/b.srt"),
        s.v("media/tv/Show/c.srt"),
    );
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&a)
        .unwrap();
    f.write_all(b"one").unwrap();
    fs::rename(&a, &b).unwrap();
    f.write_all(b"two").unwrap();
    assert_eq!(f.metadata().unwrap().len(), 6);
    fs::hard_link(&b, &c).unwrap();
    fs::remove_file(&b).unwrap();
    f.write_all(b"3").unwrap();
    assert_eq!(f.metadata().unwrap().len(), 7);
    assert_eq!(fs::read(&c).unwrap(), b"onetwo3");
    s.assert_lower_unchanged(&before);
}

/// An O_TRUNC open needs no copy-up, so it works on a lower file over the limit,
/// and a long-then-short rewrite leaves no stale tail.
#[test]
fn fuse_trunc_open_of_big_lower_is_not_a_copy_up() {
    let s = Shadow::start();
    let before = s.manifest();
    let big = s.v("torrent/downloads/big.mkv");
    let mut f = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&big)
        .unwrap();
    f.write_all(b"short").unwrap();
    drop(f);
    assert_eq!(fs::read(&big).unwrap(), b"short");
    let lib = s.v("media/tv/Show/S01E01.mkv");
    fs::write(&lib, b"a body longer than the next one").unwrap();
    fs::write(&lib, b"tiny").unwrap();
    assert_eq!(fs::read(&lib).unwrap(), b"tiny");
    assert!(!s.ops().contains(&"refused".to_string()), "{:?}", s.ops());
    s.assert_lower_unchanged(&before);
}

/// The FUSE session ending (here an outside unmount) ends the process, so the pod
/// restarts instead of serving a healthy /healthz over a dead mount.
#[test]
fn fuse_session_end_exits_the_process() {
    let mut s = Shadow::start();
    run(
        "umount",
        &["-l".as_ref(), s.d.path().join("mnt").as_os_str()],
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let st = loop {
        if let Some(st) = s.child.try_wait().unwrap() {
            break st;
        }
        assert!(
            Instant::now() < deadline,
            "still running after the session ended"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(!st.success(), "{st}");
}

/// A sidecar killed without unmounting leaves a dead mount (ENOTCONN); the next
/// start mounts over it and finds its state.
#[test]
fn fuse_restart_over_a_dead_mount() {
    let mut s = Shadow::start();
    let before = s.manifest();
    fs::write(s.v("media/tv/Show/a.srt"), b"x").unwrap();
    s.child.kill().unwrap();
    s.child.wait().unwrap();
    let mnt = s.d.path().join("mnt");
    assert_eq!(
        fs::metadata(&mnt).unwrap_err().raw_os_error(),
        Some(libc::ENOTCONN)
    );
    s.respawn();
    assert_eq!(fs::read(s.v("media/tv/Show/a.srt")).unwrap(), b"x");
    s.assert_lower_unchanged(&before);
}
