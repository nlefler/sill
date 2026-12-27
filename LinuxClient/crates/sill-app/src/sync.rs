//! The Sill Folder on this computer's disk (SyncDisk.swift): its listing, its token, and the steps the Mac's plan asks
//! for, each done only if the item is still what the plan saw. The files thread runs the rounds (`files.rs`).
//!
//! Never outside the folder and never through a link: every path is `sync::valid`, and every step reaches its item
//! through the folders on its way, each opened without following a link from the folder's own. Two names a Mac takes as
//! one (`sync::key`) are one item here too, so a step on `A.txt` never makes a second file beside `a.txt`.

use crate::files::random_id;
use ring::digest;
use rustix::fs::{self as rfs, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags};
use rustix::io::Errno;
use sill_net::b64;
use sill_proto::{SyncEntry, SyncStep};
use sill_ui_state::files::numbered;
use sill_ui_state::sync::*;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The hidden file that holds the folder's token, and the hidden folder where files wait until they are whole.
const TOKEN: &str = ".sill-folder";
const STAGING: &str = ".Sill Incoming";
/// How long a version that came from the Mac must have stood here to be kept once the Mac changes it again: a document
/// that saves itself every half minute would leave a hundred versions an hour.
const ONE_EDIT: f64 = 600.0;

const FOLDER: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// What is at a path now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    None,
    /// A regular file with this SHA-256.
    File(String),
    /// Anything else: a link, a folder, an alias, something that cannot be read, a path whose folders are not all there.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Meta {
    /// `None` for what is neither a file nor a folder.
    folder: Option<bool>,
    size: u64,
    /// Device, inode, and the change times: a hash is read again only when one moved.
    stamp: [i64; 6],
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Bytes {
    Sha(String),
    /// A Finder alias file, which is a link of the Mac's own.
    Alias,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub entries: Vec<SyncEntry>,
    pub skipped: usize,
    pub unreadable: usize,
    /// There, but left out of this round: too big, or not to be read now. One missing from `entries` alone would read
    /// as deleted.
    pub held: Vec<String>,
    folders: usize,
    pub overflow: bool,
    /// The folder itself could not be read to its end: nothing it holds is known.
    pub unknown: bool,
}

pub struct Disk {
    pub folder: PathBuf,
    /// Where a file the sync removes or replaces goes.
    removed: PathBuf,
    cache: HashMap<String, (Meta, Bytes)>,
    /// What the Mac last put here, by key: its SHA-256 and when.
    came: HashMap<String, (String, f64)>,
    folders: usize,
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.into() } else { format!("{dir}/{name}") }
}

fn alias(b: &[u8]) -> bool {
    b.len() >= 12 && &b[..4] == b"book" && &b[8..12] == b"mark"
}

#[allow(clippy::unnecessary_cast)] // the types differ from one machine to another
fn meta_of(s: &rfs::Stat) -> Meta {
    let folder = match FileType::from_raw_mode(s.st_mode) {
        FileType::RegularFile => Some(false),
        FileType::Directory => Some(true),
        _ => None,
    };
    let stamp = [s.st_dev as i64, s.st_ino as i64, s.st_mtime as i64, s.st_mtime_nsec as i64, s.st_ctime as i64, s.st_ctime_nsec as i64];
    Meta { folder, size: s.st_size.max(0) as u64, stamp }
}

/// The names in an open folder in UTF-8 order, hidden ones left out and those that are not text as `None`; an error when
/// it cannot be read to its end, which is never the same as empty.
fn names(dir: &OwnedFd) -> Result<Vec<Option<String>>, Errno> {
    let mut out = vec![];
    for e in Dir::read_from(dir)? {
        let e = e?;
        let n = e.file_name().to_bytes();
        if n.first() != Some(&b'.') {
            out.push(String::from_utf8(n.to_vec()).ok());
        }
    }
    out.sort();
    Ok(out)
}

/// What a folder holds as one SHA-256 (`SyncPaths.digest`): each item under it by its path, a file with its own.
fn digest_of(items: &mut [(String, Option<String>)]) -> String {
    items.sort();
    let mut h = digest::Context::new(&digest::SHA256);
    for (path, sha) in items {
        let line = match sha {
            Some(s) => format!("f\0{path}\0{s}\n"),
            None => format!("d\0{path}\n"),
        };
        h.update(line.as_bytes());
    }
    b64::url_encode(h.finish().as_ref())
}

fn hash(f: &mut File) -> std::io::Result<Bytes> {
    let mut h = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    let mut head: Vec<u8> = vec![];
    loop {
        let n = match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if head.len() < 12 {
            head.extend_from_slice(&buf[..n.min(12 - head.len())]);
        }
        h.update(&buf[..n]);
    }
    Ok(if alias(&head) { Bytes::Alias } else { Bytes::Sha(b64::url_encode(h.finish().as_ref())) })
}

impl Disk {
    pub fn new(folder: PathBuf) -> Disk {
        let removed = folder.with_file_name(REMOVED_NAME);
        Disk { folder, removed, cache: HashMap::new(), came: HashMap::new(), folders: 0 }
    }

    /// The folder, made if it is missing; it must be a folder and not a link to one.
    pub fn prepare(&self) -> bool {
        if std::fs::symlink_metadata(&self.folder).is_err() {
            let _ = std::fs::create_dir_all(&self.folder);
        }
        self.root().is_ok()
    }

    fn root(&self) -> Result<OwnedFd, Errno> {
        rfs::open(&self.folder, FOLDER, Mode::empty())
    }

    /// The name in `dir` that is `name` to a Mac: itself, else one of the same key, else itself.
    fn real(dir: &OwnedFd, name: &str) -> String {
        if rfs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
            return name.into();
        }
        let k = key(name);
        names(dir).ok().and_then(|n| n.into_iter().flatten().find(|n| key(n) == k)).unwrap_or(name.into())
    }

    fn open_folder(&self, rel: &str) -> Result<OwnedFd, Errno> {
        let mut fd = self.root()?;
        for p in parts(rel).into_iter().filter(|p| !p.is_empty()) {
            fd = rfs::openat(&fd, Self::real(&fd, p), FOLDER, Mode::empty())?;
        }
        Ok(fd)
    }

    /// The folder `rel` is in, and `rel`'s own name there.
    fn parent(&self, rel: &str) -> Result<(OwnedFd, String), Errno> {
        let fd = self.open_folder(rel.rsplit_once('/').map_or("", |r| r.0))?;
        let name = Self::real(&fd, last(rel));
        Ok((fd, name))
    }

    fn meta(dir: &OwnedFd, name: &str) -> Result<Meta, Errno> {
        rfs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map(|s| meta_of(&s))
    }

    fn open_in(dir: &OwnedFd, name: &str) -> Result<File, Errno> {
        rfs::openat(dir, name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()).map(File::from)
    }

    /// `rel`'s bytes, from the cache when nothing about the file moved; `None` when it cannot be read, or changed while it was.
    fn bytes(&mut self, dir: &OwnedFd, name: &str, rel: &str, m: Meta) -> Option<Bytes> {
        if let Some((_, b)) = self.cache.get(rel).filter(|c| c.0 == m) {
            return Some(b.clone());
        }
        let mut f = Self::open_in(dir, name).ok()?;
        let same = |f: &File| rfs::fstat(f).is_ok_and(|s| meta_of(&s) == m);
        if !same(&f) {
            return None;
        }
        let b = hash(&mut f).ok().filter(|_| same(&f))?;
        self.cache.insert(rel.into(), (m, b.clone()));
        Some(b)
    }

    /// The folder's token: a folder made anew or replaced has a new one, so nothing the Mac last agreed on is removed.
    pub fn token(&self) -> Option<String> {
        let dir = self.root().ok()?;
        match Self::open_in(&dir, TOKEN) {
            Ok(f) => {
                let mut s = String::new();
                f.take(64).read_to_string(&mut s).ok()?;
                let s = s.trim();
                ((16..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then(|| s.to_string())
            }
            Err(Errno::NOENT) => {
                let made = format!("{:08x}-{:08x}-{:08x}-{:08x}", random_id(), random_id(), random_id(), random_id());
                let how = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                let mut f = File::from(rfs::openat(&dir, TOKEN, how, Mode::from_raw_mode(0o644)).ok()?);
                f.write_all(made.as_bytes()).ok().map(|_| made)
            }
            Err(_) => None,
        }
    }

    pub fn list(&mut self, depth: usize) -> Listing {
        let depth = depth.clamp(1, MAX_DEPTH);
        let mut l = Listing::default();
        let mut live = HashSet::new();
        l.unknown = match self.root() {
            Ok(fd) => self.walk(&fd, "", 0, depth, &mut l, &mut live).is_none(),
            Err(_) => true,
        };
        if depth == MAX_DEPTH && !l.unknown {
            self.cache.retain(|k, _| live.contains(k));
            self.folders = l.folders;
        }
        l
    }

    /// Lists an open folder: true when it holds something left out, `None` when it cannot be read.
    fn walk(&mut self, fd: &OwnedFd, dir: &str, level: usize, depth: usize, l: &mut Listing, live: &mut HashSet<String>) -> Option<bool> {
        let (mut keys, mut left) = (HashSet::new(), false);
        for name in names(fd).ok()? {
            if l.overflow {
                break;
            }
            let Some(rel) = name.as_deref().map(|n| join(dir, n)).filter(|r| valid(r, level + 1)) else {
                (l.skipped, left) = (l.skipped + 1, true);
                continue;
            };
            let name = name.unwrap();
            let full = l.entries.len() + l.held.len() >= MAX_ENTRIES;
            let m = match Self::meta(fd, &name) {
                Err(Errno::NOENT) => continue, // gone since the names were read
                m => m,
            };
            let mut hold = |l: &mut Listing| {
                l.held.push(rel.clone());
                left = true;
            };
            match m {
                _ if full => l.overflow = true,
                Err(_) => {
                    l.unreadable += 1;
                    hold(l);
                }
                Ok(Meta { folder: None, .. }) => (l.skipped, left) = (l.skipped + 1, true),
                Ok(_) if !keys.insert(key(&name)) => (l.skipped, left) = (l.skipped + 1, true),
                Ok(Meta { folder: Some(true), .. }) => {
                    if !valid_folder(&rel, depth) {
                        (l.skipped, left) = (l.skipped + 1, true);
                        continue;
                    }
                    if l.folders >= MAX_FOLDERS {
                        l.overflow = true;
                        break;
                    }
                    let i = l.entries.len();
                    l.entries.push(SyncEntry { name: rel.clone(), folder: Some(true), ..Default::default() });
                    l.folders += 1;
                    let inside = rfs::openat(fd, &name, FOLDER, Mode::empty()).ok().and_then(|f| self.walk(&f, &rel, level + 1, depth, l, live));
                    match inside {
                        Some(true) => l.entries[i].left_out = Some(true),
                        Some(false) => {}
                        // Held back whole: neither listed nor, by its absence, gone.
                        None => {
                            l.entries.remove(i);
                            l.unreadable += 1;
                            hold(l);
                        }
                    }
                }
                Ok(m) if m.size > MAX_FILE => {
                    l.skipped += 1;
                    hold(l);
                }
                Ok(m) => match self.bytes(fd, &name, &rel, m) {
                    Some(Bytes::Sha(sha256)) => {
                        live.insert(rel.clone());
                        l.entries.push(SyncEntry { name: rel, size: m.size, sha256, ..Default::default() });
                    }
                    Some(Bytes::Alias) => {
                        live.insert(rel);
                        (l.skipped, left) = (l.skipped + 1, true);
                    }
                    None => {
                        l.unreadable += 1;
                        hold(l);
                    }
                },
            }
        }
        Some(left)
    }

    /// A cheap fingerprint of the folder, no file read: the folder is listed again only when it moved.
    pub fn signature(&self) -> u64 {
        fn walk(fd: &OwnedFd, level: usize, seen: &mut usize, h: &mut DefaultHasher) {
            let Ok(names) = names(fd) else { return false.hash(h) };
            for n in names {
                *seen += 1;
                if *seen > 2 * MAX_ENTRIES + 1 {
                    return;
                }
                n.hash(h);
                let Some(m) = n.as_deref().and_then(|n| Disk::meta(fd, n).ok()) else { continue };
                m.hash(h);
                if let (Some(true), Some(n), true) = (m.folder, &n, level + 1 < MAX_DEPTH) {
                    if let Ok(f) = rfs::openat(fd, n, FOLDER, Mode::empty()) {
                        walk(&f, level + 1, seen, h);
                    }
                }
                level.hash(h);
            }
        }
        let mut h = DefaultHasher::new();
        if let Ok(fd) = self.root() {
            walk(&fd, 0, &mut 0, &mut h);
        }
        h.finish()
    }

    pub fn state(&mut self, rel: &str) -> State {
        if !valid(rel, MAX_DEPTH) {
            return State::Other;
        }
        let Ok((dir, name)) = self.parent(rel) else { return State::Other };
        match Self::meta(&dir, &name) {
            Err(Errno::NOENT) => State::None,
            Ok(m) if m.folder == Some(false) => match self.bytes(&dir, &name, rel, m) {
                Some(Bytes::Sha(s)) => State::File(s),
                _ => State::Other,
            },
            _ => State::Other,
        }
    }

    /// What folder `rel` holds now; `None` when it is not a folder, or holds anything Sill leaves out but hidden items.
    fn folder_digest(&mut self, rel: &str) -> Option<String> {
        if !valid_folder(rel, MAX_DEPTH) {
            return None;
        }
        let mut l = Listing::default();
        let fd = self.open_folder(rel).ok()?;
        let left = self.walk(&fd, rel, parts(rel).len(), MAX_DEPTH, &mut l, &mut HashSet::new())?;
        if left || l.overflow {
            return None;
        }
        let mut items: Vec<_> = l.entries.into_iter().map(|e| (e.name[rel.len() + 1..].to_string(), (e.folder != Some(true)).then_some(e.sha256))).collect();
        Some(digest_of(&mut items))
    }

    fn holds(&mut self, s: &SyncStep) -> bool {
        if s.folder == Some(true) { self.folder_digest(&s.name).as_deref() == Some(&s.sha256) } else { self.state(&s.name) == State::File(s.sha256.clone()) }
    }

    fn forget(&mut self, rel: &str) {
        self.cache.retain(|k, _| k != rel && !inside(k, rel));
    }

    /// An item out of the folder into Removed from Sill Folder, under a free name.
    fn move_away(&self, dir: impl AsFd, name: &str, shown: &str) -> bool {
        let _ = std::fs::create_dir_all(&self.removed);
        let Ok(to) = rfs::open(&self.removed, FOLDER, Mode::empty()) else { return false };
        for n in 1..10_000 {
            match rfs::renameat_with(&dir, name, &to, numbered(shown, n), RenameFlags::NOREPLACE) {
                Ok(()) => return true,
                Err(Errno::EXIST) => {}
                Err(_) => return false,
            }
        }
        false
    }

    /// One of the plan's steps on this side but "send", which is the caller's: false when it was not done.
    pub fn apply(&mut self, s: &SyncStep) -> bool {
        match s.op.as_str() {
            "make" => {
                if !valid_folder(&s.name, MAX_DEPTH) {
                    return false;
                }
                let Ok((dir, name)) = self.parent(&s.name) else { return false };
                match Self::meta(&dir, &name) {
                    Ok(m) => m.folder == Some(true),
                    Err(_) if self.folders >= MAX_FOLDERS => false,
                    Err(_) => {
                        let made = rfs::mkdirat(&dir, &name, Mode::from_raw_mode(0o755)).is_ok();
                        self.folders += made as usize;
                        made
                    }
                }
            }
            "rename" => {
                let Some(to) = &s.to else { return false };
                let ok = if s.folder == Some(true) { valid_folder(to, MAX_DEPTH) } else { valid(to, MAX_DEPTH) };
                if !ok || key(&s.name) == key(to) || inside(&key(to), &key(&s.name)) || !self.holds(s) || self.state(to) != State::None {
                    return false;
                }
                let (Ok((from, name)), Ok((into, _))) = (self.parent(&s.name), self.parent(to)) else { return false };
                let done = rfs::renameat_with(&from, &name, &into, last(to), RenameFlags::NOREPLACE).is_ok();
                self.forget(&s.name);
                done
            }
            "remove" | "prune" => {
                let prune = s.op == "prune";
                if (prune && s.folder != Some(true)) || !self.holds(s) {
                    return false;
                }
                let Ok((dir, name)) = self.parent(&s.name) else { return false };
                // A folder whose items this round moved out is deleted when nothing at all is in it.
                let done = (prune && rfs::unlinkat(&dir, &name, AtFlags::REMOVEDIR).is_ok()) || self.move_away(&dir, &name, &name);
                self.forget(&s.name);
                done
            }
            _ => false,
        }
    }

    /// A new file for what arrives, beside the folder's own so that it moves in whole.
    pub fn stage(&self) -> std::io::Result<(PathBuf, File)> {
        let dir = self.folder.join(STAGING);
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            std::fs::create_dir(&dir)?;
        }
        let path = dir.join(format!("{:08x}.part", random_id()));
        let f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        Ok((path, f))
    }

    /// What an earlier run left half written.
    pub fn clean_staging(&self) {
        let dir = self.folder.join(STAGING);
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "part")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// A received file, whole and checked, moved to `rel`: only if what is there is what the plan saw (`base`; `None`:
    /// nothing). The version it replaces goes to Removed from Sill Folder, unless it is a step of one edit on the Mac.
    /// False: left for the next round. `staged` is gone either way.
    pub fn place(&mut self, staged: &Path, rel: &str, base: Option<&str>, sha: &str, now: f64) -> bool {
        let done = self.try_place(staged, rel, base, now).unwrap_or(false);
        let _ = std::fs::remove_file(staged);
        if done {
            self.forget(rel);
            self.came.retain(|_, c| now - c.1 < ONE_EDIT);
            self.came.insert(key(rel), (sha.into(), now));
        }
        done
    }

    fn try_place(&mut self, staged: &Path, rel: &str, base: Option<&str>, now: f64) -> std::io::Result<bool> {
        let mut head = vec![];
        File::open(staged)?.take(12).read_to_end(&mut head)?;
        if !valid(rel, MAX_DEPTH) || alias(&head) || self.state(rel) != base.map_or(State::None, |b| State::File(b.into())) {
            return Ok(false);
        }
        std::fs::set_permissions(staged, std::fs::Permissions::from_mode(0o644))?;
        let (dir, name) = self.parent(rel)?;
        let from = rfs::open(staged.parent().unwrap(), FOLDER, Mode::empty())?;
        let part = staged.file_name().unwrap();
        let Some(base) = base else {
            return Ok(rfs::renameat_with(&from, part, &dir, &name, RenameFlags::NOREPLACE).is_ok());
        };
        let keep = !self.came.get(&key(rel)).is_some_and(|c| c.0 == base && now - c.1 < ONE_EDIT);
        // The two change places in one move, so the folder never lacks the file; what came out must be the version the
        // plan saw, or it goes back.
        match rfs::renameat_with(&from, part, &dir, &name, RenameFlags::EXCHANGE) {
            Ok(()) => {
                let old = File::open(staged).and_then(|mut f| hash(&mut f)).ok();
                let ok = old == Some(Bytes::Sha(base.into())) && (!keep || self.move_away(&from, &part.to_string_lossy(), &name));
                if !ok {
                    rfs::renameat_with(&from, part, &dir, &name, RenameFlags::EXCHANGE)?;
                }
                Ok(ok)
            }
            // A file system that cannot swap: the old one out first, then the new one in.
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
                Ok(self.move_away(&dir, &name, &name) && rfs::renameat_with(&from, part, &dir, &name, RenameFlags::NOREPLACE).is_ok())
            }
            Err(_) => Ok(false),
        }
    }

    /// A file of the folder's, for sending.
    pub fn open(&self, rel: &str) -> std::io::Result<File> {
        let (dir, name) = self.parent(rel)?;
        Ok(Self::open_in(&dir, &name)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf, Disk);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn tmp(name: &str) -> Tmp {
        let dir = std::env::temp_dir().join(format!("sill-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = Disk::new(dir.join(FOLDER_NAME));
        assert!(d.prepare());
        Tmp(dir, d)
    }
    fn sha(b: &[u8]) -> String {
        b64::url_encode(digest::digest(&digest::SHA256, b).as_ref())
    }
    impl Tmp {
        fn write(&self, rel: &str, b: &[u8]) {
            let p = self.1.folder.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        }
        fn staged(&self, b: &[u8]) -> PathBuf {
            let (p, mut f) = self.1.stage().unwrap();
            f.write_all(b).unwrap();
            p
        }
        fn read(&self, rel: &str) -> Option<Vec<u8>> {
            std::fs::read(self.1.folder.join(rel)).ok()
        }
        fn removed(&self) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(self.0.join(REMOVED_NAME)).map(|d| d.map(|e| e.unwrap().file_name().into_string().unwrap()).collect()).unwrap_or_default();
            v.sort();
            v
        }
    }
    fn step(op: &str, name: &str, sha256: String, folder: bool) -> SyncStep {
        SyncStep { op: op.into(), name: name.into(), to: None, sha256, folder: folder.then_some(true) }
    }

    #[test]
    fn the_listing_says_all_or_holds_back() {
        let mut t = tmp("list");
        t.write("b.txt", b"b");
        t.write("Notes/a.txt", b"a");
        t.write("Notes/App.app/x", b"x");
        t.write(".hidden", b"h");
        t.write("alias", b"book\0\0\0\0mark rest");
        t.write("B.TXT", b"twin");
        std::os::unix::fs::symlink("/etc", t.1.folder.join("link")).unwrap();
        let l = t.1.list(MAX_DEPTH);
        let names: Vec<_> = l.entries.iter().map(|e| (e.name.as_str(), e.left_out)).collect();
        assert_eq!(names, [("B.TXT", None), ("Notes", Some(true)), ("Notes/a.txt", None)]);
        assert_eq!((l.skipped, l.unreadable, l.overflow, l.unknown), (4, 0, false, false));
        assert_eq!(l.entries[2].sha256, sha(b"a"));
        let l = t.1.list(1);
        assert_eq!((l.entries.len(), l.skipped), (1, 4), "a round without folders");
        // A folder that cannot be read is held, never gone; root reads all.
        let p = t.1.folder.join("Notes");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_dir(&p).is_err() {
            let l = t.1.list(MAX_DEPTH);
            assert_eq!((l.held, l.unreadable), (vec!["Notes".to_string()], 1));
        }
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&t.1.folder).unwrap();
        assert!(t.1.list(1).unknown);
    }

    #[test]
    fn the_token_stays_and_the_signature_moves() {
        let t = tmp("token");
        let a = t.1.token().unwrap();
        assert_eq!(t.1.token().unwrap(), a);
        let s = t.1.signature();
        assert_eq!(t.1.signature(), s);
        t.write("Deep/er/a", b"1");
        assert_ne!(t.1.signature(), s);
        std::fs::write(t.1.folder.join(TOKEN), "short").unwrap();
        assert_eq!(t.1.token(), None);
    }

    #[test]
    fn steps_only_on_what_the_plan_saw() {
        let mut t = tmp("steps");
        t.write("a.txt", b"a");
        assert!(!t.1.apply(&step("remove", "a.txt", sha(b"b"), false)));
        assert!(t.1.apply(&step("make", "Notes", String::new(), true)));
        let to = |s: SyncStep, to: &str| SyncStep { to: Some(to.into()), ..s };
        assert!(!t.1.apply(&to(step("rename", "a.txt", sha(b"a"), false), "../a.txt")));
        assert!(!t.1.apply(&to(step("rename", "a.txt", sha(b"a"), false), "A.txt")), "the same to a Mac");
        assert!(t.1.apply(&to(step("rename", "a.txt", sha(b"a"), false), "notes/b.txt")), "a folder by its key");
        assert_eq!(t.read("Notes/b.txt").as_deref(), Some(&b"a"[..]));
        let d = digest_of(&mut [("b.txt".into(), Some(sha(b"a")))]);
        assert!(!t.1.apply(&step("remove", "Notes", digest_of(&mut []), true)), "it holds a file");
        assert!(t.1.apply(&step("remove", "Notes", d, true)));
        assert_eq!(t.removed(), ["Notes"]);
        // Through a link: never.
        std::fs::create_dir(t.0.join("out")).unwrap();
        std::fs::write(t.0.join("out/x"), b"x").unwrap();
        std::os::unix::fs::symlink(t.0.join("out"), t.1.folder.join("in")).unwrap();
        assert!(!t.1.apply(&step("remove", "in/x", sha(b"x"), false)));
        assert!(t.1.open("in/x").is_err());
        t.1.apply(&step("make", "Empty", String::new(), true));
        assert!(t.1.apply(&step("prune", "Empty", digest_of(&mut []), true)));
        assert_eq!(t.removed(), ["Notes"], "an empty folder is only deleted");
    }

    #[test]
    fn a_file_is_placed_only_on_what_the_plan_saw_and_the_old_one_is_kept() {
        let mut t = tmp("place");
        let p = t.staged(b"one");
        assert!(t.1.place(&p, "a.txt", None, &sha(b"one"), 0.0) && !p.exists());
        let p = t.staged(b"two");
        assert!(!t.1.place(&p, "A.txt", None, &sha(b"two"), 1.0), "something is there");
        t.write("a.txt", b"mine");
        let p = t.staged(b"two");
        assert!(!t.1.place(&p, "a.txt", Some(&sha(b"one")), &sha(b"two"), 1.0) && !p.exists());
        assert_eq!(t.read("a.txt").as_deref(), Some(&b"mine"[..]));
        let p = t.staged(b"two");
        assert!(t.1.place(&p, "a.txt", Some(&sha(b"mine")), &sha(b"two"), 1.0));
        assert_eq!(std::fs::read(t.0.join(REMOVED_NAME).join("a.txt")).unwrap(), b"mine");
        // The Mac's own version of a moment ago is a step of one edit; one that stood is kept.
        let p = t.staged(b"three");
        assert!(t.1.place(&p, "a.txt", Some(&sha(b"two")), &sha(b"three"), 30.0));
        assert_eq!(t.removed(), ["a.txt"]);
        let p = t.staged(b"four");
        assert!(t.1.place(&p, "a.txt", Some(&sha(b"three")), &sha(b"four"), 700.0));
        assert_eq!(t.removed(), ["a 2.txt", "a.txt"]);
        assert_eq!(t.read("a.txt").as_deref(), Some(&b"four"[..]));
    }
}
