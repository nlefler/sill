//! Files between this computer and the Mac (kinds 34 and 49): a thread that reads, writes and hashes, so a slow
//! disk never holds up the picture. The rules are `sill_ui_state::files`; the session lets both kinds through only
//! with a Mac this computer paired with.
//!
//! What arrives goes to `Downloads/Sill`: into a partial file first, and under its own name only once it is whole.
//! Nothing there is ever overwritten.

use crate::sync::{Disk, State};
use ring::{digest, rand::SecureRandom};
use sill_net::{b64, Command, SessionHandle};
use sill_proto::{FileChunk, FileTransfer, OfferedFile, SyncStep};
use sill_ui_state::files::*;
use sill_ui_state::sync::{self, SyncView};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender as Tx};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[allow(clippy::large_enum_variant)] // a few at a time, never stored
pub enum Msg {
    /// A session began, or (`None`) ended.
    Session(Option<SessionHandle>),
    Host(Host),
    Transfer(FileTransfer),
    Chunk(FileChunk),
    Send(Vec<PathBuf>),
    Get,
    Answer(bool),
    Cancel,
}

/// What decides whether files may go now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Host {
    pub mac: String,
    /// The window list's `files`: 1 takes them, 2 gives them too.
    pub files: Option<i64>,
    pub locked: bool,
    pub away: bool,
    pub ask_before: bool,
    /// This computer's switch for the Sill Folder, the window list's `sync` (0: the Mac's switch is off), and whether the
    /// Mac takes this session as a paired one.
    pub sync_on: bool,
    pub sync: Option<i64>,
    pub paired: Option<bool>,
}

/// How long a line about something finished stays.
const NOTE_SECS: f64 = 10.0;

/// The desktop's download folder, else `~/Downloads`; with `Sill` under it.
pub fn default_folder() -> PathBuf {
    desktop_folder("XDG_DOWNLOAD_DIR", "Downloads")
}

/// `Sill Folder` in the home folder, as on the Mac.
pub fn sync_folder() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into())).join(sync::FOLDER_NAME)
}

/// The folder `user-dirs.dirs` names `key`, else `fallback` in the home folder; with `Sill` under it.
pub fn desktop_folder(key: &str, fallback: &str) -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()));
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let named = std::fs::read_to_string(config.join("user-dirs.dirs")).ok().and_then(|t| user_dir(&t, key, &home));
    named.unwrap_or_else(|| home.join(fallback)).join("Sill")
}

fn user_dir(user_dirs: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let v = user_dirs.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))?.trim().trim_matches('"');
    match v.strip_prefix("$HOME") {
        Some(rest) => Some(home.join(rest.trim_start_matches('/'))),
        None => Some(PathBuf::from(v)).filter(|p| p.is_absolute()),
    }
}

/// The disk's room at `dir`, or at its nearest folder that is there.
fn free_space(dir: &Path) -> Option<u64> {
    let there = dir.ancestors().find(|d| d.is_dir())?;
    let s = rustix::fs::statvfs(there).ok()?;
    Some(s.f_bavail.saturating_mul(s.f_frsize))
}

pub(crate) fn random_id() -> u32 {
    let mut b = [0u8; 4];
    ring::rand::SystemRandom::new().fill(&mut b).expect("the system's random numbers");
    u32::from_be_bytes(b)
}

/// Put the finished `part` in `dir` as `name`, or "name 2" when that is taken. The name is claimed with a file made
/// anew, so nothing there is replaced and no link is followed.
fn keep(part: &Path, dir: &Path, name: &str) -> std::io::Result<String> {
    for n in 1..10_000 {
        let try_name = numbered(name, n);
        let to = dir.join(&try_name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&to) {
            Ok(_) => {
                return std::fs::rename(part, &to).map(|_| try_name).inspect_err(|_| {
                    let _ = std::fs::remove_file(&to);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

struct Incoming {
    rx: Receiver,
    partial: Option<(PathBuf, File, digest::Context)>,
    /// A Sill Folder offer: what each file is and may replace.
    sync: Option<HashMap<u32, OfferedFile>>,
}

struct Outgoing {
    tx: Sender,
    paths: Vec<PathBuf>,
    open: Option<(usize, File, digest::Context)>,
    /// Files of the Sill Folder, `paths` inside it.
    sync: bool,
}

/// The Sill Folder's rounds on this session.
struct Rounds {
    disk: Disk,
    /// This session has a listing of this computer's: only then are the Mac's plan and offers taken.
    listed: bool,
    /// How deep it went, and the files it named.
    depth: usize,
    files: HashMap<String, (u64, String)>,
    sent_at: Option<f64>,
    retry_at: Option<f64>,
    signature: u64,
    listed_at: f64,
    skipped: usize,
    unread: usize,
    state: SyncView,
    was_on: bool,
}

struct Worker<V: Fn(FilesView)> {
    folder: PathBuf,
    show: V,
    shown: FilesView,
    clock: Instant,
    session: Option<SessionHandle>,
    host: Host,
    incoming: Option<Incoming>,
    outgoing: Option<Outgoing>,
    rounds: Option<Rounds>,
    /// This computer's own Get Files, waiting for the person at the Mac.
    pick: Option<(u32, f64)>,
    note: Option<(String, f64)>,
    last_input: Arc<AtomicU64>,
}

pub struct FilesWorker {
    tx: Tx<Msg>,
    clock: Instant,
    /// Milliseconds on `clock` of the last input sent to the Mac, plus one; 0 before any.
    last_input: Arc<AtomicU64>,
}

impl FilesWorker {
    /// `show` gets the view after every change, on the worker's thread.
    pub fn spawn(folder: PathBuf, sync_folder: Option<PathBuf>, show: impl Fn(FilesView) + Send + 'static) -> FilesWorker {
        let (tx, rx) = channel();
        let (clock, last_input) = (Instant::now(), Arc::new(AtomicU64::new(0)));
        let mut w = Worker {
            folder,
            show,
            shown: FilesView::default(),
            clock,
            session: None,
            host: Host::default(),
            incoming: None,
            outgoing: None,
            rounds: sync_folder.map(|f| Rounds {
                disk: Disk::new(f),
                listed: false,
                depth: 1,
                files: HashMap::new(),
                sent_at: None,
                retry_at: None,
                signature: 0,
                listed_at: 0.0,
                skipped: 0,
                unread: 0,
                state: SyncView::Syncing,
                was_on: false,
            }),
            pick: None,
            note: None,
            last_input: last_input.clone(),
        };
        std::thread::Builder::new()
            .name("sill-files".into())
            .spawn(move || loop {
                let busy = w.incoming.is_some() || w.outgoing.is_some();
                match rx.recv_timeout(Duration::from_millis(if busy { 50 } else { 500 })) {
                    Ok(m) => w.take(m),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        w.end_session();
                        return;
                    }
                }
                w.tick();
                w.publish();
            })
            .expect("spawn files thread");
        FilesWorker { tx, clock, last_input }
    }

    pub fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
    }

    /// Input went to the Mac: files keep out of its way for a second.
    pub fn input_sent(&self) {
        self.last_input.store(self.clock.elapsed().as_millis() as u64 + 1, Ordering::Relaxed);
    }
}

impl<V: Fn(FilesView)> Worker<V> {
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    fn mac(&self) -> &str {
        if self.host.mac.is_empty() { "the Mac" } else { &self.host.mac }
    }

    fn say(&mut self, text: String) {
        self.note = Some((text, self.now() + NOTE_SECS));
    }

    fn send(&self, c: Command) {
        if let Some(s) = &self.session {
            s.send(c);
        }
    }

    fn take(&mut self, m: Msg) {
        let now = self.now();
        match m {
            Msg::Session(s) => {
                self.end_session();
                self.session = s;
                self.host = Host { ask_before: self.host.ask_before, ..Host::default() };
            }
            Msg::Host(h) => self.host = h,
            Msg::Transfer(t) => self.transfer(t, now),
            Msg::Chunk(c) => {
                let acts = self.incoming.as_mut().map(|i| i.rx.part(&c, now)).unwrap_or_default();
                self.receive(acts, &c.bytes);
            }
            Msg::Send(paths) => self.offer(paths, now),
            Msg::Get => {
                if self.gets() && self.incoming.as_ref().is_none_or(|i| i.sync.is_some()) && self.pick.is_none() {
                    let id = random_id();
                    self.pick = Some((id, now));
                    self.send(Command::FileTransfer(FileTransfer::pick(id)));
                }
            }
            Msg::Answer(yes) => {
                let acts = self.incoming.as_mut().map(|i| if yes { i.rx.accept(now) } else { i.rx.decline(reason::DECLINED) });
                self.receive(acts.unwrap_or_default(), &[]);
            }
            Msg::Cancel => {
                let acts = self.incoming.as_mut().map(|i| i.rx.stop(reason::CANCELLED, true));
                self.receive(acts.unwrap_or_default(), &[]);
                let acts = self.outgoing.as_mut().map(|o| o.tx.stop(reason::CANCELLED, true));
                self.sending(acts.unwrap_or_default());
                if let Some((id, _)) = self.pick.take() {
                    self.send(Command::FileTransfer(FileTransfer::cancel(id, reason::CANCELLED)));
                }
            }
        }
    }

    fn end_session(&mut self) {
        if let Some(r) = &mut self.rounds {
            (r.listed, r.was_on) = (false, false);
        }
        let acts = self.incoming.as_mut().map(|i| i.rx.stop(reason::LOST, false));
        self.receive(acts.unwrap_or_default(), &[]);
        let acts = self.outgoing.as_mut().map(|o| o.tx.stop(reason::LOST, false));
        self.sending(acts.unwrap_or_default());
        self.pick = None;
    }

    fn sends(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.proven()) && !self.host.locked && self.host.files.unwrap_or(0) >= 1
    }

    fn gets(&self) -> bool {
        self.sends() && self.host.files.unwrap_or(0) >= 2
    }

    fn transfer(&mut self, t: FileTransfer, now: f64) {
        let ours = |id: u32| t.transfer == Some(id);
        match t.op.as_str() {
            "offer" => self.offered(&t, now),
            "syncPlan" => self.planned(t, now),
            "syncAsk" => {
                if let Some(r) = self.rounds.as_mut().filter(|r| r.listed) {
                    r.retry_at = Some(now);
                }
            }
            "answer" | "ack" | "done" if self.outgoing.as_ref().is_some_and(|o| ours(o.tx.transfer)) => {
                let o = &mut self.outgoing.as_mut().unwrap().tx;
                let acts = match t.op.as_str() {
                    "answer" => o.answered(&t, now),
                    "ack" => o.acked(&t, now),
                    _ => o.done(&t),
                };
                self.sending(with_message(acts, &t, self.mac()));
            }
            "end" if self.incoming.as_ref().is_some_and(|i| ours(i.rx.offer.transfer)) => {
                let acts = self.incoming.as_mut().unwrap().rx.end(&t, now);
                self.receive(acts, &[]);
            }
            "cancel" => {
                if self.incoming.as_ref().is_some_and(|i| ours(i.rx.offer.transfer)) {
                    let acts = self.incoming.as_mut().unwrap().rx.peer_cancelled(t.reason.as_deref());
                    self.receive(with_message(acts, &t, self.mac()), &[]);
                } else if self.outgoing.as_ref().is_some_and(|o| ours(o.tx.transfer)) {
                    let acts = self.outgoing.as_mut().unwrap().tx.peer_cancelled(t.reason.as_deref());
                    self.sending(with_message(acts, &t, self.mac()));
                } else if self.pick.is_some_and(|(id, _)| ours(id)) {
                    self.pick = None;
                    let line = reason_line(t.reason.as_deref().unwrap_or(""), self.mac(), None, t.message.as_deref());
                    self.say(line);
                }
            }
            // "picking" says the Mac's panel is up, which the line already says; anything else is a later build's.
            _ => {}
        }
    }

    // ---- to the Mac

    fn offer(&mut self, paths: Vec<PathBuf>, now: f64) {
        let mac = self.mac().to_string();
        self.yield_sync();
        if self.outgoing.is_some() {
            return self.say(reason_line(reason::BUSY, &mac, None, None));
        }
        if !self.sends() {
            return self.say(reason_line(if self.host.locked { "locked" } else { "off" }, &mac, None, None));
        }
        if paths.len() > MAX_FILES {
            return self.say(reason_line(reason::TOO_MANY, &mac, None, None));
        }
        let mut files: Vec<OfferedFile> = vec![];
        for p in &paths {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match std::fs::metadata(p) {
                Ok(m) if m.is_file() => {
                    let mut id = random_id();
                    while files.iter().any(|f| f.id == id) {
                        id = random_id();
                    }
                    files.push(OfferedFile { id, name: clean_name(&name), size: m.len(), ..Default::default() });
                }
                Ok(_) => return self.say(format!("\u{201c}{}\u{201d} is a folder. Sill sends files.", clean_name(&name))),
                Err(_) => return self.say(reason_line(reason::CANT_READ, &mac, Some(&clean_name(&name)), None)),
            }
        }
        if files.is_empty() {
            return;
        }
        let (tx, offer) = Sender::new(random_id(), files, None, now);
        if tx.total() > MAX_BYTES {
            return self.say(reason_line(reason::TOO_BIG, &mac, None, None));
        }
        self.note = None;
        self.outgoing = Some(Outgoing { tx, paths, open: None, sync: false });
        self.send(Command::FileTransfer(offer));
    }

    /// Everything the window lets go now.
    fn pump(&mut self) {
        let input = self.last_input.load(Ordering::Relaxed);
        let active = input > 0 && self.clock.elapsed().as_millis() as u64 + 1 < input + 1000;
        let room = window(self.host.away, active);
        while let Some(act) = self.outgoing.as_mut().and_then(|o| o.tx.next(room)) {
            self.sending(vec![act]);
        }
    }

    fn sending(&mut self, acts: Vec<Act>) {
        for act in acts {
            match act {
                Act::Send(t) => self.send(Command::FileTransfer(t)),
                Act::SendPart { file, offset, count } => {
                    let o = self.outgoing.as_mut().unwrap();
                    match read_part(o, self.rounds.as_ref().map(|r| &r.disk), file, offset, count) {
                        Ok(bytes) => {
                            let f = &o.tx.files[file];
                            let c = FileChunk { id: f.id, total: f.size, offset, bytes };
                            self.send(Command::FileChunk(c));
                        }
                        Err(_) => {
                            let acts = o.tx.stop(reason::CANT_READ, true);
                            return self.sending(acts);
                        }
                    }
                }
                Act::SendEnd(file) => {
                    let o = self.outgoing.as_mut().unwrap();
                    let sha = match o.open.take() {
                        Some((i, _, d)) if i == file => d.finish(),
                        _ => digest::digest(&digest::SHA256, b""),
                    };
                    let t = FileTransfer::end(o.tx.transfer, o.tx.files[file].id, b64::url_encode(sha.as_ref()));
                    self.send(Command::FileTransfer(t));
                }
                Act::Completed(_) | Act::Ended { .. } if self.outgoing.as_ref().is_some_and(|o| o.sync) => {
                    self.outgoing = None;
                    self.sync_moved();
                }
                Act::Completed(kept) => {
                    self.outgoing = None;
                    self.say(format!("Sent {} to {}, in {DEFAULT_PLACE}.", count_words(kept.len()), self.mac()));
                }
                Act::Ended { reason, .. } => {
                    let one = self.outgoing.take().filter(|o| o.tx.files.len() == 1).map(|o| o.tx.files[0].name.clone());
                    let line = reason_line(&reason, self.mac(), one.as_deref(), Some(&reason));
                    self.say(line);
                }
                Act::Open(_) | Act::Write(_) | Act::Finish(..) | Act::DeletePartials => {}
            }
        }
    }

    // ---- from the Mac

    fn offered(&mut self, t: &FileTransfer, now: f64) {
        let Some(id) = t.transfer else { return };
        let Some(o) = offer(t) else { return self.send(Command::FileTransfer(FileTransfer::refused(id, reason::DAMAGED))) };
        if t.sync == Some(true) {
            return self.sync_offered(o, now);
        }
        self.yield_sync();
        let asked = o.asked && self.pick.is_some_and(|(p, at)| p == id && now - at <= PANEL_LIMIT + PICK_SLACK);
        if asked {
            self.pick = None;
        }
        let how = answer(&o, self.incoming.is_some(), self.host.ask_before, asked, free_space(&self.folder));
        if let Answer::Refuse(why) = how {
            self.send(Command::FileTransfer(FileTransfer::refused(id, why)));
            // A second offer beside a running one is the Mac's to explain.
            if why != reason::BUSY {
                let line = reason_line_here(why, self.mac(), None, None);
                self.say(line);
            }
            return;
        }
        self.note = None;
        self.incoming = Some(Incoming { rx: Receiver::new(o, now), partial: None, sync: None });
        if how == Answer::Accept {
            let acts = self.incoming.as_mut().unwrap().rx.accept(now);
            self.receive(acts, &[]);
        }
    }

    fn receive(&mut self, acts: Vec<Act>, bytes: &[u8]) {
        for act in acts {
            let now = self.now();
            match act {
                Act::Send(t) => self.send(Command::FileTransfer(t)),
                Act::Open(_) => {
                    let syncs = self.incoming.as_ref().is_some_and(|i| i.sync.is_some());
                    let made = match self.rounds.as_ref().filter(|_| syncs) {
                        Some(r) => r.disk.stage(),
                        None => {
                            let path = self.folder.join(format!(".sill-{:08x}.part", random_id()));
                            let f = std::fs::create_dir_all(&self.folder).and_then(|_| std::fs::OpenOptions::new().write(true).create_new(true).open(&path));
                            f.map(|f| (path, f))
                        }
                    };
                    let i = self.incoming.as_mut().unwrap();
                    match made {
                        Ok((path, f)) => i.partial = Some((path, f, digest::Context::new(&digest::SHA256))),
                        Err(_) => {
                            let acts = i.rx.stop(reason::CANT_SAVE, true);
                            return self.receive(acts, &[]);
                        }
                    }
                }
                Act::Write(_) => {
                    let i = self.incoming.as_mut().unwrap();
                    let written = i.partial.as_mut().is_some_and(|(_, f, d)| {
                        d.update(bytes);
                        f.write_all(bytes).is_ok()
                    });
                    if !written {
                        let acts = i.rx.stop(reason::CANT_SAVE, true);
                        return self.receive(acts, &[]);
                    }
                }
                Act::Finish(n, sha) => {
                    let i = self.incoming.as_mut().unwrap();
                    let result = match i.partial.take() {
                        Some((path, f, d)) => {
                            drop(f);
                            let whole = b64::url_encode(d.finish().as_ref()) == sha;
                            let id = i.rx.offer.files[n].id;
                            let kept = match (i.sync.as_ref().map(|s| &s[&id]), &mut self.rounds) {
                                _ if !whole => Err(reason::DAMAGED),
                                (Some(m), Some(r)) if m.sha256.as_deref() == Some(sha.as_str()) => {
                                    // What is there changed meanwhile: left for the next round.
                                    r.disk.place(&path, &m.name, m.base.as_deref().filter(|b| !b.is_empty()), &sha, now);
                                    Ok(m.name.clone())
                                }
                                (Some(_), _) => Err(reason::DAMAGED),
                                (None, _) => keep(&path, &self.folder, &i.rx.names[n]).map_err(|_| reason::CANT_SAVE),
                            };
                            if kept.is_err() {
                                let _ = std::fs::remove_file(&path);
                            }
                            kept
                        }
                        None => Err(reason::CANT_SAVE),
                    };
                    let acts = i.rx.finished(result, now);
                    self.receive(acts, &[]);
                }
                Act::DeletePartials => {
                    if let Some((path, ..)) = self.incoming.as_mut().and_then(|i| i.partial.take()) {
                        let _ = std::fs::remove_file(path);
                    }
                }
                Act::Completed(_) | Act::Ended { .. } if self.incoming.as_ref().is_some_and(|i| i.sync.is_some()) => {
                    self.incoming = None;
                    self.sync_moved();
                }
                Act::Completed(kept) => {
                    self.incoming = None;
                    let what = if let [one] = kept.as_slice() { format!("\u{201c}{one}\u{201d}") } else { count_words(kept.len()) };
                    self.say(format!("Saved {what} from {} in {}.", self.mac(), self.folder.display()));
                }
                Act::Ended { reason, .. } => {
                    let one = self.incoming.take().filter(|i| i.rx.names.len() == 1).map(|i| i.rx.names[0].clone());
                    let line = reason_line_here(&reason, self.mac(), one.as_deref(), Some(&reason));
                    self.say(line);
                }
                Act::SendPart { .. } | Act::SendEnd(_) => {}
            }
        }
    }

    // ---- the Sill Folder (docs/files-sync-plan.md, DeviceFiles.swift)

    fn syncs(&self) -> bool {
        let h = &self.host;
        self.rounds.is_some() && h.sync_on && !h.locked && h.sync.unwrap_or(0) >= 1 && h.paired == Some(true) && self.session.as_ref().is_some_and(|s| s.proven())
    }

    fn sync_view(&self) -> SyncView {
        let h = &self.host;
        let connected = self.session.is_some();
        match (&self.rounds, h.sync) {
            (None, _) => SyncView::Off,
            (_, None) if connected => SyncView::Older,
            (_, Some(..=0)) if connected => SyncView::MacOff,
            _ if !h.sync_on => SyncView::Off,
            _ if connected && h.paired == Some(false) => SyncView::Unpaired,
            (Some(r), _) if self.syncs() => r.state.clone(),
            _ => SyncView::Waiting,
        }
    }

    fn sync_moving(&self) -> bool {
        self.outgoing.as_ref().is_some_and(|o| o.sync) || self.incoming.as_ref().is_some_and(|i| i.sync.is_some())
    }

    fn stop_sync(&mut self, why: &'static str) {
        let acts = self.outgoing.as_mut().filter(|o| o.sync).map(|o| o.tx.stop(why, true));
        self.sending(acts.unwrap_or_default());
        let acts = self.incoming.as_mut().filter(|i| i.sync.is_some()).map(|i| i.rx.stop(why, true));
        self.receive(acts.unwrap_or_default(), &[]);
    }

    /// A person's files go first: the folder's stop, and it lists again once these are done.
    fn yield_sync(&mut self) {
        if self.sync_moving() {
            self.stop_sync(reason::BUSY);
            let now = self.now();
            self.rounds.as_mut().unwrap().retry_at = Some(now);
        }
    }

    /// Files moved either way: the Mac asks for the next listing, and this is for an ask that is lost.
    fn sync_moved(&mut self) {
        let (now, moving) = (self.now(), self.sync_moving());
        if let Some(r) = self.rounds.as_mut().filter(|_| !moving) {
            r.retry_at = Some(now + 2.0 * sync::LOOK_EVERY);
        }
    }

    fn sync_tick(&mut self, now: f64) {
        let on = self.syncs();
        let Some(r) = &mut self.rounds else { return };
        if on != r.was_on {
            r.was_on = on;
            (r.listed, r.sent_at, r.retry_at) = (false, None, on.then_some(now));
            if on {
                r.state = SyncView::Syncing;
                r.disk.clean_staging();
            } else if self.session.is_some() {
                self.stop_sync("off");
            }
        }
        let busy = self.outgoing.is_some() || self.incoming.is_some() || self.pick.is_some();
        let r = self.rounds.as_mut().unwrap();
        if r.sent_at.is_some_and(|t| now - t > sync::ANSWER_WAIT) {
            (r.sent_at, r.retry_at) = (None, Some(now));
        }
        if !on || r.sent_at.is_some() || busy {
            return;
        }
        let due = match r.retry_at {
            Some(t) => now >= t,
            None => now - r.listed_at >= sync::LOOK_EVERY && (now - r.listed_at >= sync::LIST_EVERY || r.disk.signature() != r.signature),
        };
        if due {
            self.sync_list(now);
        }
    }

    fn sync_list(&mut self, now: f64) {
        let depth = if self.host.sync.unwrap_or(0) >= 2 { sync::MAX_DEPTH } else { 1 };
        let r = self.rounds.as_mut().unwrap();
        r.listed_at = now;
        // Taken before the listing: what changes while it is read is seen by the next look.
        r.signature = r.disk.signature();
        let ready = r.disk.prepare();
        let l = r.disk.list(depth);
        let wait = |r: &mut Rounds, why| (r.retry_at, r.state) = (Some(now + sync::RETRY), why);
        if !ready || l.unknown {
            return wait(r, SyncView::Unreadable);
        }
        // Which of too many items are listed would shift with each new one: no listing.
        if l.overflow {
            return wait(r, SyncView::Refused(reason::TOO_MANY.into()));
        }
        let files = l.entries.iter().filter(|e| e.folder != Some(true)).map(|e| (e.name.clone(), (e.size, e.sha256.clone()))).collect();
        let list = r.disk.token().map(|t| FileTransfer::sync_list(t, l.entries, l.skipped as i64, l.held, depth as i64));
        let Some(list) = list.filter(|l| l.payload().is_some()) else { return wait(r, SyncView::Unreadable) };
        (r.files, r.depth, r.skipped, r.unread) = (files, depth, l.skipped, l.unreadable);
        (r.listed, r.sent_at, r.retry_at) = (true, Some(now), None);
        if !matches!(r.state, SyncView::InSync { .. }) {
            r.state = SyncView::Syncing;
        }
        self.send(Command::FileTransfer(list));
    }

    /// The Mac's plan: its refusal, or this computer's steps in order, then the files it asked for.
    fn planned(&mut self, t: FileTransfer, now: f64) {
        let moving = self.sync_moving();
        let Some(r) = self.rounds.as_mut().filter(|r| r.listed && r.was_on) else { return };
        r.sent_at = None;
        if let (None, Some(why)) = (&t.steps, &t.reason) {
            // Busy ends with an ask of the Mac's, or with a look that comes anyway.
            if why == reason::BUSY {
                r.retry_at = Some(now + 2.0 * sync::LOOK_EVERY);
            } else {
                (r.retry_at, r.state) = (Some(now + sync::RETRY), SyncView::Refused(why.clone()));
            }
            return;
        }
        let steps = t.steps.unwrap_or_default();
        let none = steps.is_empty();
        let fits = |p: &str| sync::valid(p, r.depth);
        let steps: Vec<SyncStep> = steps.into_iter().filter(|s| fits(&s.name) && s.to.as_deref().is_none_or(fits)).collect();
        let mut sends = vec![];
        for s in steps {
            if s.op == "send" {
                sends.push(s);
            } else {
                r.disk.apply(&s);
            }
        }
        let count = |n: Option<i64>| n.unwrap_or(0).clamp(0, sync::MAX_ENTRIES as i64) as usize;
        r.state = if none && !moving {
            SyncView::InSync { skipped: r.skipped + count(t.skipped), unread: r.unread + count(t.unreadable), folders: r.depth > 1 }
        } else {
            SyncView::Syncing
        };
        self.sync_send(sends, now);
    }

    /// The files the plan asked for, each still as the listing had it, as one offer.
    fn sync_send(&mut self, steps: Vec<SyncStep>, now: f64) {
        if self.outgoing.is_some() {
            return;
        }
        let r = self.rounds.as_mut().unwrap();
        let mut files: Vec<OfferedFile> = vec![];
        for s in steps.into_iter().take(MAX_FILES) {
            let Some(&(size, _)) = r.files.get(&s.name).filter(|f| f.1 == s.sha256) else { continue };
            if r.disk.state(&s.name) != State::File(s.sha256.clone()) {
                continue;
            }
            let mut id = random_id();
            while files.iter().any(|f| f.id == id) {
                id = random_id();
            }
            files.push(OfferedFile { id, name: s.name, size, sha256: Some(s.sha256), ..Default::default() });
        }
        if files.is_empty() {
            return;
        }
        let transfer = random_id();
        let (tx, _) = Sender::new(transfer, files.clone(), None, now);
        self.outgoing = Some(Outgoing { tx, paths: vec![], open: None, sync: true });
        self.send(Command::FileTransfer(FileTransfer::sync_offer(transfer, files)));
    }

    /// The Mac's files for the folder: taken at once, every one a path and a digest this side's own listing allows.
    fn sync_offered(&mut self, o: Offer, now: f64) {
        let mut keys = std::collections::HashSet::new();
        let hash = |s: &str| b64::url_decode(s).is_some_and(|b| b.len() == 32);
        let depth = self.rounds.as_ref().filter(|r| r.listed && r.was_on).map(|r| r.depth);
        let fits = depth.is_some_and(|d| {
            o.files.len() <= MAX_FILES
                && o.files.iter().all(|f| {
                    let base = f.base.as_deref().filter(|b| !b.is_empty()).is_none_or(hash);
                    sync::valid(&f.name, d) && keys.insert(sync::key(&f.name)) && f.size <= sync::MAX_FILE && base && f.sha256.as_deref().is_some_and(hash)
                })
        });
        let why = if self.incoming.is_some() {
            reason::BUSY
        } else if !fits {
            reason::DECLINED
        } else if free_space(&self.rounds.as_ref().unwrap().disk.folder).is_some_and(|f| f < o.total.saturating_add(KEEP_FREE)) {
            reason::NO_ROOM
        } else {
            let moves = o.files.iter().map(|f| (f.id, f.clone())).collect();
            let mut rx = Receiver::new(o, now);
            let acts = rx.accept(now);
            self.incoming = Some(Incoming { rx, partial: None, sync: Some(moves) });
            self.rounds.as_mut().unwrap().state = SyncView::Syncing;
            return self.receive(acts, &[]);
        };
        self.send(Command::FileTransfer(FileTransfer::refused(o.transfer, why)));
    }

    // ---- time, and what the window shows

    fn tick(&mut self) {
        let now = self.now();
        let acts = self.incoming.as_mut().map(|i| i.rx.tick(now)).unwrap_or_default();
        self.receive(acts, &[]);
        let acts = self.outgoing.as_mut().map(|o| o.tx.tick(now)).unwrap_or_default();
        self.sending(acts);
        self.pump();
        self.sync_tick(now);
        if self.pick.is_some_and(|(_, at)| now - at > PANEL_LIMIT + PICK_SLACK) {
            self.pick = None;
        }
        if self.note.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.note = None;
        }
    }

    fn view(&self) -> FilesView {
        let mac = self.mac();
        let part = |done: u64, all: u64| if all == 0 { 0.0 } else { (done as f64 / all as f64) as f32 };
        let what = |n: usize, bytes: u64| format!("{} ({})", count_words(n), size_words(bytes));
        let (mut moving, mut offered) = (None, None);
        if let Some(o) = self.outgoing.as_ref().filter(|o| !o.sync) {
            let all = what(o.tx.files.len(), o.tx.total());
            let line = if o.tx.phase == Phase::Asking { format!("Offering {all} to {mac}\u{2026}") } else { format!("Sending {all} to {mac}") };
            moving = Some((line, part(o.tx.acked, o.tx.total())));
        }
        if let Some(i) = self.incoming.as_ref().filter(|i| i.sync.is_none()) {
            let all = what(i.rx.names.len(), i.rx.offer.total);
            if i.rx.phase == Phase::Asking {
                let names = i.rx.names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                let more = if i.rx.names.len() > 3 { ", \u{2026}" } else { "" };
                offered = Some(format!("{mac} offers {all}: {names}{more}"));
            } else {
                moving = Some((format!("Getting {all} from {mac}"), part(i.rx.total_written, i.rx.offer.total)));
            }
        }
        let note = self.note.as_ref().map(|(t, _)| t.clone()).or_else(|| self.pick.map(|_| format!("Choose files on {mac}.")));
        let sends = self.sends() && self.outgoing.as_ref().is_none_or(|o| o.sync);
        let gets = self.gets() && self.incoming.as_ref().is_none_or(|i| i.sync.is_some()) && self.pick.is_none();
        FilesView { sends, gets, note, moving, offered, sync: self.sync_view() }
    }

    fn publish(&mut self) {
        let v = self.view();
        if v != self.shown {
            (self.show)(v.clone());
            self.shown = v;
        }
    }
}

/// The Mac's own words for a reason this build does not know stand in for it.
fn with_message(mut acts: Vec<Act>, t: &FileTransfer, mac: &str) -> Vec<Act> {
    for a in &mut acts {
        if let (Act::Ended { reason, by_peer: true }, Some(m)) = (a, t.message.as_deref()) {
            if reason_line(reason, mac, None, None) == reason_line("", mac, None, None) {
                *reason = m.to_string();
            }
        }
    }
    acts
}

fn read_part(o: &mut Outgoing, disk: Option<&Disk>, file: usize, offset: u64, count: usize) -> std::io::Result<Vec<u8>> {
    if o.open.as_ref().is_none_or(|(i, ..)| *i != file) {
        debug_assert_eq!(offset, 0);
        let f = match disk.filter(|_| o.sync) {
            Some(d) => d.open(&o.tx.files[file].name)?,
            None => File::open(&o.paths[file])?,
        };
        o.open = Some((file, f, digest::Context::new(&digest::SHA256)));
    }
    let (_, f, d) = o.open.as_mut().unwrap();
    let mut bytes = vec![0u8; count];
    f.read_exact(&mut bytes)?; // a file cut short since the offer cannot be sent whole
    d.update(&bytes);
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sill_mockhost::{modern, MockConfig, MockHost};
    use sill_net::{connect, Event, Identity, PinMode, Session, SessionConfig};
    use std::sync::Mutex;

    struct Rig {
        rt: tokio::runtime::Runtime,
        host: MockHost,
        s: Session,
        w: FilesWorker,
        view: Arc<Mutex<FilesView>>,
        dir: PathBuf,
    }

    impl Rig {
        fn new(name: &str, ask_before: bool) -> Rig {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            let dir = std::env::temp_dir().join(format!("sill-files-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let (host, s) = rt.block_on(async {
                let host = MockHost::start(MockConfig { modern: true, ..Default::default() }).await.unwrap();
                let mut opts = crate::client::connect_options(Identity::generate_in_memory().unwrap(), "test", PinMode::Pinned(host.fingerprint), SessionConfig::default());
                opts.proven = true;
                let s = connect(("127.0.0.1", host.port()), opts).await.unwrap();
                (host, s)
            });
            let view = Arc::new(Mutex::new(FilesView::default()));
            let v2 = view.clone();
            let w = FilesWorker::spawn(dir.join("Sill"), Some(dir.join(sync::FOLDER_NAME)), move |v| *v2.lock().unwrap() = v);
            w.send(Msg::Session(Some(s.handle.clone())));
            w.send(Msg::Host(Host { mac: "Mini".into(), files: Some(2), ask_before, ..Default::default() }));
            Rig { rt, host, s, w, view, dir }
        }

        /// Feed the session's file messages to the worker until the view passes `done`.
        fn until(&mut self, done: impl Fn(&FilesView) -> bool) -> FilesView {
            self.wait(|v, _| done(v))
        }

        fn wait(&mut self, done: impl Fn(&FilesView, &[sill_proto::Message]) -> bool) -> FilesView {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                let v = self.view.lock().unwrap().clone();
                if done(&v, &self.host.received()) {
                    return v;
                }
                assert!(Instant::now() < end, "timed out: {v:?}");
                match self.rt.block_on(async { tokio::time::timeout(Duration::from_millis(20), self.s.events.recv()).await }) {
                    Ok(Some(Event::FileTransfer(t))) => self.w.send(Msg::Transfer(t)),
                    Ok(Some(Event::FileChunk(c))) => self.w.send(Msg::Chunk(c)),
                    _ => {}
                }
            }
        }

        fn saved(&self) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(self.dir.join("Sill")).map(|d| d.map(|e| e.unwrap().file_name().into_string().unwrap()).collect()).unwrap_or_default();
            v.sort();
            v
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn noted(v: &FilesView, what: &str) -> bool {
        v.note.as_ref().is_some_and(|n| n.contains(what))
    }

    #[test]
    fn files_go_to_the_mac_whole() {
        let mut r = Rig::new("send", true);
        let (big, empty) = (r.dir.join("big.bin"), r.dir.join("empty.txt"));
        // More than the window, so it waits for acknowledgements.
        let bytes: Vec<u8> = (0..1_500_000u32).map(|i| (i * 7) as u8).collect();
        std::fs::write(&big, &bytes).unwrap();
        std::fs::write(&empty, b"").unwrap();
        r.w.send(Msg::Send(vec![big, empty]));
        r.until(|v| noted(v, "Sent 2 files to Mini"));
        let got: Vec<u8> = r.host.received().iter().filter(|m| m.kind == sill_proto::Kind::FileChunk).flat_map(|m| FileChunk::decode(&m.payload).unwrap().bytes).collect();
        assert_eq!(got, bytes, "the mock checked each digest, too");
        r.w.send(Msg::Send(vec![r.dir.clone()]));
        r.until(|v| noted(v, "is a folder"));
        r.w.send(Msg::Send(vec![r.dir.join("gone.txt")]));
        r.until(|v| noted(v, "couldn\u{2019}t read \u{201c}gone.txt\u{201d}"));
    }

    #[test]
    fn get_files_saves_under_a_free_name_without_asking() {
        let mut r = Rig::new("get", true);
        r.until(|v| v.gets);
        r.w.send(Msg::Get);
        r.until(|v| noted(v, "Saved"));
        r.w.send(Msg::Get);
        r.until(|v| noted(v, "From Mac 2.txt"));
        assert_eq!(r.saved(), ["From Mac 2.txt", "From Mac.txt"], "nothing replaced, no partial left");
        assert_eq!(std::fs::read(r.dir.join("Sill/From Mac.txt")).unwrap(), modern::GIVEN);
    }

    #[test]
    fn an_offer_waits_for_the_person_and_a_damaged_file_is_not_kept() {
        let mut r = Rig::new("offer", true);
        r.until(|v| v.gets);
        let tell = |t: FileTransfer| Msg::Transfer(t);
        let file = |id, size| OfferedFile { id, name: "../evil.sh".into(), size, ..Default::default() };
        r.w.send(tell(FileTransfer::offer(5, vec![file(1, 3)], None)));
        let v = r.until(|v| v.offered.is_some());
        assert_eq!(v.offered.as_deref(), Some("Mini offers 1 file (3 bytes): File..-evil.sh"));
        assert!(r.saved().is_empty());
        r.w.send(Msg::Answer(true));
        r.w.send(Msg::Chunk(FileChunk { id: 1, total: 3, offset: 0, bytes: b"abc".to_vec() }));
        r.w.send(tell(FileTransfer::end(5, 1, modern::sha256(b"other"))));
        r.until(|v| noted(v, "arrive whole"));
        assert!(r.saved().is_empty());
        // Declined, and a second offer beside one that waits.
        r.w.send(tell(FileTransfer::offer(6, vec![file(1, 3)], None)));
        r.until(|v| v.offered.is_some());
        r.w.send(tell(FileTransfer::offer(7, vec![file(1, 3)], None)));
        r.w.send(Msg::Answer(false));
        r.until(|v| v.offered.is_none() && noted(v, "declined"));
        let refused = |id| move |m: &sill_proto::Message| FileTransfer::read(&m.payload).filter(|t| t.op == "answer" && t.transfer == Some(id) && t.accept == Some(false)).and_then(|t| t.reason);
        assert!(r.rt.block_on(r.host.wait_for(Duration::from_secs(3), |m| {
            let files: Vec<_> = m.iter().filter(|m| m.kind == sill_proto::Kind::FileTransfer).collect();
            files.iter().find_map(|m| refused(7)(m)).as_deref() == Some("busy") && files.iter().find_map(|m| refused(6)(m)).as_deref() == Some("declined")
        })));
    }

    #[test]
    fn a_lost_connection_leaves_no_partial() {
        let mut r = Rig::new("lost", false);
        r.until(|v| v.gets);
        r.w.send(Msg::Transfer(FileTransfer::offer(5, vec![OfferedFile { id: 1, name: "a".into(), size: 10, ..Default::default() }], None)));
        r.w.send(Msg::Chunk(FileChunk { id: 1, total: 10, offset: 0, bytes: b"abc".to_vec() }));
        let v = r.until(|v| v.moving.as_ref().is_some_and(|(_, p)| *p > 0.0));
        assert_eq!(v.moving.unwrap().0, "Getting 1 file (10 bytes) from Mini");
        assert_eq!(r.saved().len(), 1, "the partial");
        r.w.send(Msg::Session(None));
        r.until(|v| noted(v, "ended"));
        assert!(r.saved().is_empty());
    }

    #[test]
    fn the_sill_folder_syncs_both_ways() {
        let mut r = Rig::new("sync", true);
        let folder = r.dir.join(sync::FOLDER_NAME);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mine.txt"), b"mine").unwrap();
        std::fs::write(folder.join("old.txt"), b"old").unwrap();
        let tell = |r: &Rig, t: FileTransfer| r.w.send(Msg::Transfer(t));
        let sent = |r: &Rig, op: &str| r.host.received().iter().filter(|m| m.kind == sill_proto::Kind::FileTransfer).filter_map(|m| FileTransfer::read(&m.payload)).filter(|t| t.op == op).collect::<Vec<_>>();
        let file = |id, name: &str, b: &[u8], base: Option<&[u8]>| OfferedFile { id, name: name.into(), size: b.len() as u64, sha256: Some(modern::sha256(b)), base: base.map(modern::sha256), ..Default::default() };
        // Before this computer listed, nothing of it is taken.
        tell(&r, FileTransfer::sync_offer(3, vec![file(1, "x", b"x", None)]));
        r.until(|v| v.sync == SyncView::Older);
        r.w.send(Msg::Host(Host { mac: "Mini".into(), files: Some(2), sync_on: true, sync: Some(2), paired: Some(true), ..Default::default() }));
        r.until(|v| matches!(v.sync, SyncView::InSync { skipped: 0, folders: true, .. }));
        assert!(sent(&r, "answer").iter().any(|t| t.transfer == Some(3) && t.accept == Some(false)));
        let list = sent(&r, "syncList").pop().unwrap();
        assert_eq!(list.entries.unwrap().iter().map(|e| e.name.clone()).collect::<Vec<_>>(), ["mine.txt", "old.txt"]);
        // A plan: one file goes to the Mac, one goes away, and a path outside the folder is never touched.
        std::fs::write(r.dir.join("out.txt"), b"out").unwrap();
        let step = |op: &str, name: &str, b: &[u8]| SyncStep { op: op.into(), name: name.into(), sha256: modern::sha256(b), ..Default::default() };
        let steps = vec![step("remove", "old.txt", b"old"), step("remove", "../out.txt", b"out"), step("send", "mine.txt", b"mine")];
        tell(&r, FileTransfer { op: "syncPlan".into(), steps: Some(steps), ..Default::default() });
        let chunk = |m: &sill_proto::Message| m.kind == sill_proto::Kind::FileChunk && FileChunk::decode(&m.payload).unwrap().bytes == b"mine";
        r.wait(|_, m| m.iter().any(chunk));
        assert!(!folder.join("old.txt").exists() && r.dir.join("out.txt").exists() && r.dir.join(sync::REMOVED_NAME).join("old.txt").exists());
        r.until(|v| v.sends);
        // The Mac's files: one new, one over what is here, one over what is no longer here.
        let offer = FileTransfer::sync_offer(8, vec![file(1, "new.txt", b"new", None), file(2, "mine.txt", b"theirs", Some(b"mine")), file(3, "gone.txt", b"g", Some(b"was"))]);
        std::thread::sleep(Duration::from_millis(100));
        tell(&r, offer);
        for (id, b) in [(1, &b"new"[..]), (2, b"theirs"), (3, b"g")] {
            r.w.send(Msg::Chunk(FileChunk { id, total: b.len() as u64, offset: 0, bytes: b.to_vec() }));
            tell(&r, FileTransfer::end(8, id, modern::sha256(b)));
        }
        r.wait(|_, m| m.iter().filter_map(|m| FileTransfer::read(&m.payload)).any(|t| t.op == "done" && t.transfer == Some(8)));
        assert_eq!(std::fs::read(folder.join("new.txt")).unwrap(), b"new");
        assert_eq!(std::fs::read(folder.join("mine.txt")).unwrap(), b"theirs");
        assert!(!folder.join("gone.txt").exists());
        assert_eq!(std::fs::read(r.dir.join(sync::REMOVED_NAME).join("mine.txt")).unwrap(), b"mine");
        // The Mac asks for the next round.
        let before = sent(&r, "syncList").len();
        tell(&r, FileTransfer { op: "syncAsk".into(), ..Default::default() });
        let lists = |m: &[sill_proto::Message]| m.iter().filter_map(|m| FileTransfer::read(&m.payload)).filter(|t| t.op == "syncList").count();
        r.wait(|v, m| lists(m) > before && matches!(v.sync, SyncView::InSync { .. }));
        assert!(r.view.lock().unwrap().note.is_none(), "a sync says nothing in Files");
    }

    #[test]
    fn the_download_folder_is_the_desktops() {
        let home = Path::new("/home/me");
        assert_eq!(user_dir("# x\nXDG_DOWNLOAD_DIR=\"$HOME/Stuff/In\"\n", "XDG_DOWNLOAD_DIR", home), Some("/home/me/Stuff/In".into()));
        assert_eq!(user_dir("XDG_DOWNLOAD_DIR=\"/data/in\"", "XDG_DOWNLOAD_DIR", home), Some("/data/in".into()));
        assert_eq!(user_dir("XDG_DOWNLOAD_DIR=\"in\"", "XDG_DOWNLOAD_DIR", home), None);
        assert_eq!(user_dir("", "XDG_DOWNLOAD_DIR", home), None);
    }
}
