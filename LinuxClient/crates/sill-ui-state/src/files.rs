//! The rules of files between this computer and the Mac (`Sources/StreamProtocol/FilePolicy.swift`): what a name
//! becomes, how much may be on its way, each transfer's ledger at its sender and its receiver, and the words.
//! Pure, time injected; the app's `files` module reads, writes and sends.

use sill_proto::{DropPoint, FileChunk, FileTransfer, OfferedFile};

pub const MAX_FILES: usize = 500;
pub const MAX_BYTES: u64 = 100_000_000_000;
/// Room left on the disk after a transfer.
pub const KEEP_FREE: u64 = 2_000_000_000;
pub const ANSWER_WAIT: f64 = 60.0;
pub const STALL_LIMIT: f64 = 30.0;
/// How long the Mac's Open panel may stand, and the slack its answer has.
pub const PANEL_LIMIT: f64 = 180.0;
pub const PICK_SLACK: f64 = 30.0;
/// Where files go on the Mac, in its words' place.
pub const DEFAULT_PLACE: &str = "Downloads \u{203a} Sill";

/// Reasons as the wire has them.
pub mod reason {
    pub const BUSY: &str = "busy";
    pub const TOO_MANY: &str = "tooMany";
    pub const TOO_BIG: &str = "tooBig";
    pub const NO_ROOM: &str = "noRoom";
    pub const DECLINED: &str = "declined";
    pub const NO_ANSWER: &str = "noAnswer";
    pub const STALLED: &str = "stalled";
    pub const DAMAGED: &str = "damaged";
    pub const LOST: &str = "lost";
    pub const CANT_SAVE: &str = "cantSave";
    pub const CANT_READ: &str = "cantRead";
    pub const CANCELLED: &str = "cancelled";
}

// ---- names

const MAX_NAME: usize = 200;
const MAX_EXT: usize = 16;

fn trimmed(s: &str) -> &str {
    s.trim_start().trim_end_matches(|c: char| c.is_whitespace() || c == '.')
}

pub fn split(name: &str) -> (&str, Option<&str>) {
    match name.rfind('.') {
        Some(d) if d > 0 && d < name.len() - 1 && name.len() - d - 1 <= MAX_EXT => (&name[..d], Some(&name[d + 1..])),
        _ => (name, None),
    }
}

/// `FileNames.clean`: a name from the other end as one path component: never a directory, never hidden.
pub fn clean_name(name: &str) -> String {
    let dashed: String = name.chars().map(|c| if matches!(c, '\0' | '/' | ':') { '-' } else { c }).collect();
    // `label` drops control and format characters, and makes any space one space.
    let mut out = trimmed(&sill_net::safetext::label(&dashed, usize::MAX)).to_string();
    if out.starts_with('.') || out.is_empty() {
        out = format!("File{out}");
    }
    if out.len() > MAX_NAME {
        let (base, ext) = split(&out);
        let budget = ext.map_or(MAX_NAME, |e| MAX_NAME - e.len() - 1);
        let mut end = budget.min(base.len());
        while !base.is_char_boundary(end) {
            end -= 1;
        }
        let kept = if end == 0 { "File" } else { &base[..end] };
        out = trimmed(&ext.map_or(kept.to_string(), |e| format!("{kept}.{e}"))).to_string();
    }
    out
}

/// The `n`th name to try for a file whose own is taken: "name 2.ext".
pub fn numbered(name: &str, n: usize) -> String {
    match split(name) {
        _ if n < 2 => name.to_string(),
        (base, Some(ext)) => format!("{base} {n}.{ext}"),
        (base, None) => format!("{base} {n}"),
    }
}

// ---- how much may be on its way, so the picture and the person's input come first

pub const CHUNK: usize = 64 * 1024;

/// Bytes sent and not yet acknowledged, at most. `active`: an input went to the Mac within the last second.
pub fn window(away: bool, active: bool) -> u64 {
    match (away, active) {
        (true, true) => 64 * 1024,
        (true, false) | (false, true) => 128 * 1024,
        (false, false) => 512 * 1024,
    }
}

// ---- an offer, as a receiver reads it

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub transfer: u32,
    pub files: Vec<OfferedFile>,
    pub total: u64,
    /// These answer this computer's own Get Files.
    pub asked: bool,
}

/// `None` for an offer without its number, without files, or with a file's id twice.
pub fn offer(t: &FileTransfer) -> Option<Offer> {
    let files = t.files.clone().filter(|f| !f.is_empty())?;
    let mut ids: Vec<u32> = files.iter().map(|f| f.id).collect();
    ids.sort_unstable();
    if t.op != "offer" || ids.windows(2).any(|w| w[0] == w[1]) {
        return None;
    }
    let total = files.iter().fold(0u64, |a, f| a.saturating_add(f.size));
    Some(Offer { transfer: t.transfer?, files, total, asked: t.asked == Some(true) })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Accept,
    /// Ask the person.
    Ask,
    Refuse(&'static str),
}

/// `asked_for`: this computer's own Get Files, still waiting, is what it answers. `free`: the disk's room.
pub fn answer(o: &Offer, receiving: bool, ask_before: bool, asked_for: bool, free: Option<u64>) -> Answer {
    if receiving {
        Answer::Refuse(reason::BUSY)
    } else if o.files.len() > MAX_FILES {
        Answer::Refuse(reason::TOO_MANY)
    } else if o.total > MAX_BYTES {
        Answer::Refuse(reason::TOO_BIG)
    } else if free.is_some_and(|f| f < o.total.saturating_add(KEEP_FREE)) {
        Answer::Refuse(reason::NO_ROOM)
    } else if ask_before && !asked_for {
        Answer::Ask
    } else {
        Answer::Accept
    }
}

// ---- the ledger at the receiver

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Offered, not answered yet.
    Asking,
    Moving,
    /// (Sender) everything sent, the other end keeps the last file.
    Finishing,
    Done,
    Stopped,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // a few at a time, never stored
pub enum Act {
    Send(FileTransfer),
    /// Receiver: start this file's partial.
    Open(usize),
    /// Receiver: append the part just taken to this file.
    Write(usize),
    /// Receiver: check this file's digest and keep it, then call [`Receiver::finished`].
    Finish(usize, String),
    DeletePartials,
    /// Sender: read and send this part.
    SendPart { file: usize, offset: u64, count: usize },
    /// Sender: send this file's digest.
    SendEnd(usize),
    /// Everything arrived, with the names kept.
    Completed(Vec<String>),
    /// It stopped, and why.
    Ended { reason: String, by_peer: bool },
}

#[derive(Clone, Debug)]
pub struct Receiver {
    pub offer: Offer,
    pub names: Vec<String>,
    pub phase: Phase,
    current: usize,
    written: u64,
    pub total_written: u64,
    kept: Vec<String>,
    last_progress: f64,
}

impl Receiver {
    pub fn new(offer: Offer, now: f64) -> Receiver {
        let names = offer.files.iter().map(|f| clean_name(&f.name)).collect();
        Receiver { offer, names, phase: Phase::Asking, current: 0, written: 0, total_written: 0, kept: vec![], last_progress: now }
    }

    pub fn is_over(&self) -> bool {
        matches!(self.phase, Phase::Done | Phase::Stopped)
    }

    pub fn accept(&mut self, now: f64) -> Vec<Act> {
        if self.phase != Phase::Asking {
            return vec![];
        }
        (self.phase, self.last_progress) = (Phase::Moving, now);
        vec![Act::Send(FileTransfer::accepted(self.offer.transfer)), Act::Open(0)]
    }

    pub fn decline(&mut self, why: &str) -> Vec<Act> {
        if self.phase != Phase::Asking {
            return vec![];
        }
        self.phase = Phase::Stopped;
        vec![Act::Send(FileTransfer::refused(self.offer.transfer, why)), Act::Ended { reason: why.into(), by_peer: false }]
    }

    /// A kind 34 for this transfer: only the next part of the file being taken is one.
    pub fn part(&mut self, c: &FileChunk, now: f64) -> Vec<Act> {
        if self.phase != Phase::Moving {
            return vec![];
        }
        let f = &self.offer.files[self.current];
        let n = c.bytes.len() as u64;
        if c.id != f.id || c.total != f.size || c.offset != self.written || n == 0 || c.bytes.len() > FileChunk::MAX_BYTES || n > f.size - self.written {
            return self.stop(reason::DAMAGED, true);
        }
        self.written += n;
        self.total_written += n;
        self.last_progress = now;
        vec![Act::Write(self.current), Act::Send(FileTransfer::ack(self.offer.transfer, f.id, self.written))]
    }

    pub fn end(&mut self, t: &FileTransfer, now: f64) -> Vec<Act> {
        if self.phase != Phase::Moving {
            return vec![];
        }
        let f = &self.offer.files[self.current];
        match &t.sha256 {
            Some(sha) if t.file == Some(f.id) && self.written == f.size => {
                self.last_progress = now;
                vec![Act::Finish(self.current, sha.clone())]
            }
            _ => self.stop(reason::DAMAGED, true),
        }
    }

    /// The file is kept under a name, or why not.
    pub fn finished(&mut self, result: Result<String, &'static str>, now: f64) -> Vec<Act> {
        if self.phase != Phase::Moving {
            return vec![];
        }
        match result {
            Err(why) => self.stop(why, true),
            Ok(name) => {
                self.kept.push(name);
                self.current += 1;
                (self.written, self.last_progress) = (0, now);
                if self.current < self.offer.files.len() {
                    return vec![Act::Open(self.current)];
                }
                self.phase = Phase::Done;
                vec![Act::Send(FileTransfer::done(self.offer.transfer, self.kept.clone(), "Downloads")), Act::Completed(self.kept.clone())]
            }
        }
    }

    pub fn peer_cancelled(&mut self, why: Option<&str>) -> Vec<Act> {
        if self.is_over() {
            return vec![];
        }
        self.phase = Phase::Stopped;
        vec![Act::DeletePartials, Act::Ended { reason: why.unwrap_or(reason::LOST).into(), by_peer: true }]
    }

    pub fn stop(&mut self, why: &str, tell_peer: bool) -> Vec<Act> {
        if self.is_over() {
            return vec![];
        }
        self.phase = Phase::Stopped;
        let mut out = vec![Act::DeletePartials];
        if tell_peer {
            out.push(Act::Send(FileTransfer::cancel(self.offer.transfer, why)));
        }
        out.push(Act::Ended { reason: why.into(), by_peer: false });
        out
    }

    pub fn tick(&mut self, now: f64) -> Vec<Act> {
        match self.phase {
            Phase::Asking if now - self.last_progress >= ANSWER_WAIT => self.stop(reason::NO_ANSWER, true),
            Phase::Moving if now - self.last_progress >= STALL_LIMIT => self.stop(reason::STALLED, true),
            _ => vec![],
        }
    }
}

// ---- the ledger at the sender

#[derive(Clone, Debug)]
pub struct Sender {
    pub transfer: u32,
    pub files: Vec<OfferedFile>,
    pub phase: Phase,
    current: usize,
    sent_in_file: u64,
    sent: u64,
    pub acked: u64,
    last_progress: f64,
}

impl Sender {
    /// The ledger and its offer; `drop`: where in the picture the files were let go.
    pub fn new(transfer: u32, files: Vec<OfferedFile>, drop: Option<DropPoint>, now: f64) -> (Sender, FileTransfer) {
        let offer = FileTransfer::offer(transfer, files.clone(), drop);
        (Sender { transfer, files, phase: Phase::Asking, current: 0, sent_in_file: 0, sent: 0, acked: 0, last_progress: now }, offer)
    }

    pub fn total(&self) -> u64 {
        self.files.iter().fold(0, |a, f| a.saturating_add(f.size))
    }

    pub fn is_over(&self) -> bool {
        matches!(self.phase, Phase::Done | Phase::Stopped)
    }

    pub fn answered(&mut self, t: &FileTransfer, now: f64) -> Vec<Act> {
        if self.phase != Phase::Asking {
            return vec![];
        }
        if t.accept == Some(true) {
            (self.phase, self.last_progress) = (Phase::Moving, now);
            return vec![];
        }
        self.phase = Phase::Stopped;
        vec![Act::Ended { reason: t.reason.clone().unwrap_or_else(|| reason::DECLINED.into()), by_peer: true }]
    }

    /// The next part, or a file's end, when the window has room.
    pub fn next(&mut self, window: u64) -> Option<Act> {
        if self.phase != Phase::Moving {
            return None;
        }
        let size = self.files[self.current].size;
        if self.sent_in_file < size {
            let count = (CHUNK as u64).min(size - self.sent_in_file);
            let in_flight = self.sent - self.acked;
            if in_flight > 0 && in_flight + count > window {
                return None;
            }
            let part = Act::SendPart { file: self.current, offset: self.sent_in_file, count: count as usize };
            self.sent_in_file += count;
            self.sent += count;
            return Some(part);
        }
        let ended = self.current;
        (self.current, self.sent_in_file) = (self.current + 1, 0);
        if self.current == self.files.len() {
            self.phase = Phase::Finishing;
        }
        Some(Act::SendEnd(ended))
    }

    pub fn acked(&mut self, t: &FileTransfer, now: f64) -> Vec<Act> {
        if !matches!(self.phase, Phase::Moving | Phase::Finishing) {
            return vec![];
        }
        let at = t.offset.and_then(|o| {
            let k = self.files.iter().position(|f| Some(f.id) == t.file).filter(|k| o <= self.files[*k].size)?;
            Some(self.files[..k].iter().map(|f| f.size).sum::<u64>() + o)
        });
        match at {
            Some(at) if at >= self.acked && at <= self.sent => {
                (self.acked, self.last_progress) = (at, now);
                vec![]
            }
            _ => self.stop(reason::DAMAGED, true),
        }
    }

    pub fn done(&mut self, t: &FileTransfer) -> Vec<Act> {
        if self.is_over() {
            return vec![];
        }
        let kept = t.kept.clone().unwrap_or_default();
        if self.phase != Phase::Finishing || self.acked != self.total() || kept.len() != self.files.len() {
            return self.stop(reason::DAMAGED, true);
        }
        self.phase = Phase::Done;
        vec![Act::Completed(kept)]
    }

    pub fn peer_cancelled(&mut self, why: Option<&str>) -> Vec<Act> {
        if self.is_over() {
            return vec![];
        }
        self.phase = Phase::Stopped;
        vec![Act::Ended { reason: why.unwrap_or(reason::LOST).into(), by_peer: true }]
    }

    pub fn stop(&mut self, why: &str, tell_peer: bool) -> Vec<Act> {
        if self.is_over() {
            return vec![];
        }
        self.phase = Phase::Stopped;
        let mut out = vec![];
        if tell_peer {
            out.push(Act::Send(FileTransfer::cancel(self.transfer, why)));
        }
        out.push(Act::Ended { reason: why.into(), by_peer: false });
        out
    }

    pub fn tick(&mut self, now: f64) -> Vec<Act> {
        match self.phase {
            Phase::Asking if now - self.last_progress >= ANSWER_WAIT => self.stop(reason::NO_ANSWER, true),
            Phase::Moving | Phase::Finishing if now - self.last_progress >= STALL_LIMIT => self.stop(reason::STALLED, true),
            _ => vec![],
        }
    }
}

// ---- the words

/// `FilesCopy.reasonLine`; `name`: the one file it is about, `message`: the Mac's own words for a reason not known here.
pub fn reason_line(why: &str, mac: &str, name: Option<&str>, message: Option<&str>) -> String {
    let quoted = name.map(|n| format!("\u{201c}{n}\u{201d}"));
    match why {
        "off" => format!("{mac} doesn\u{2019}t take files now."),
        "notPaired" => "Files go only between paired devices.".into(),
        "locked" => format!("{mac} is locked. Unlock it to send files."),
        "busy" => format!("Another transfer with {mac} is still going. Try again when it\u{2019}s done."),
        "tooMany" => format!("That\u{2019}s more than {MAX_FILES} files. Send fewer at a time."),
        "tooBig" => format!("That\u{2019}s more than {} GB. Send less at a time.", MAX_BYTES / 1_000_000_000),
        "noRoom" => format!("There isn\u{2019}t enough room on {mac} for these files."),
        "rate" => "Too many at once. Try again in a moment.".into(),
        "declined" => format!("{mac} declined the files."),
        "noAnswer" => format!("Nobody answered on {mac}."),
        "stalled" => "The transfer stopped moving. Send it again.".into(),
        "damaged" => format!("{} didn\u{2019}t arrive whole. Send it again.", quoted.as_deref().unwrap_or("The file")),
        "lost" => format!("The connection to {mac} ended. Send it again."),
        "cantSave" => format!("{mac} couldn\u{2019}t save {}.", quoted.as_deref().unwrap_or("the files")),
        "cantRead" => format!("Sill couldn\u{2019}t read {} on this computer.", quoted.as_deref().unwrap_or("the file")),
        "nothingChosen" => format!("No files were chosen on {mac}."),
        "background" => "Sending stopped when Sill left the screen. Send it again.".into(),
        "cancelled" => "The transfer was stopped.".into(),
        "dark" => format!("{mac}\u{2019}s screen is dark, so nobody can choose files there now. Send them with Sill\u{2019}s menu on {mac} when you\u{2019}re at it."),
        "tookTooLong" => format!("Nobody chose files on {mac} for {} minutes, so it stopped asking.", PANEL_LIMIT as i64 / 60),
        _ => match sill_net::safetext::label(message.unwrap_or(""), 200) {
            own if own.is_empty() => format!("{mac} couldn\u{2019}t take the files."),
            own => own,
        },
    }
}

/// The same when files come here: whose disk and whose answer it is turns around.
pub fn reason_line_here(why: &str, mac: &str, name: Option<&str>, message: Option<&str>) -> String {
    match why {
        "noRoom" => "There isn\u{2019}t enough room on this computer for these files.".into(),
        "cantSave" => "Sill couldn\u{2019}t save the files on this computer.".into(),
        "cantRead" => format!("{mac} couldn\u{2019}t read the files."),
        "declined" => "You declined the files.".into(),
        "noAnswer" => "The files were not taken in time.".into(),
        _ => reason_line(why, mac, name, message),
    }
}

/// `FilesCopy.size`: "1.2 MB".
pub fn size_words(bytes: u64) -> String {
    if bytes == 1 {
        return "1 byte".into();
    }
    for (scale, unit) in [(1e12, "TB"), (1e9, "GB"), (1e6, "MB"), (1e3, "KB")] {
        let v = bytes as f64 / scale;
        if v >= 1.0 {
            return if v < 10.0 { format!("{v:.1} {unit}") } else { format!("{v:.0} {unit}") };
        }
    }
    format!("{bytes} bytes")
}

pub fn count_words(n: usize) -> String {
    if n == 1 { "1 file".into() } else { format!("{n} files") }
}

/// What the window shows of files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilesView {
    /// The Mac takes files from this computer now; else why not, when that is worth a line.
    pub sends: bool,
    pub gets: bool,
    pub note: Option<String>,
    /// "Sending 3 files to Mini", with how far it is, 0 to 1.
    pub moving: Option<(String, f32)>,
    /// The Mac offers files, waiting for the person.
    pub offered: Option<String>,
    /// The Sill Folder.
    pub sync: crate::sync::SyncView,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_can_never_leave_the_folder_or_hide() {
        for (from, to) in [
            ("a.txt", "a.txt"),
            ("../../etc/passwd", "File..-..-etc-passwd"),
            (".bashrc", "File.bashrc"),
            ("..", "File"),
            ("", "File"),
            ("a\u{202e}txt.exe", "atxt.exe"),
            ("a\nb: c. ", "a b- c"),
            ("a\0b", "a-b"),
        ] {
            assert_eq!(clean_name(from), to, "{from:?}");
        }
        let long = clean_name(&format!("{}.tar", "é".repeat(300)));
        assert!(long.len() <= 200 && long.ends_with(".tar"));
        assert_eq!((numbered("a.txt", 1), numbered("a.txt", 2), numbered("notes", 3)), ("a.txt".into(), "a 2.txt".into(), "notes 3".into()));
    }

    fn file(id: u32, size: u64) -> OfferedFile {
        OfferedFile { id, name: format!("f{id}"), size, ..Default::default() }
    }

    fn offered(files: Vec<OfferedFile>) -> Offer {
        offer(&FileTransfer::offer(9, files, None)).unwrap()
    }

    #[test]
    fn offers_are_read_and_answered() {
        assert!(offer(&FileTransfer::offer(9, vec![], None)).is_none());
        assert!(offer(&FileTransfer::offer(9, vec![file(1, 1), file(1, 2)], None)).is_none(), "an id twice");
        let o = offered(vec![file(1, u64::MAX), file(2, 5)]);
        assert_eq!(answer(&o, false, true, false, None), Answer::Refuse("tooBig"));
        let o = offered(vec![file(1, 100)]);
        assert_eq!(answer(&o, false, true, false, None), Answer::Ask);
        assert_eq!(answer(&o, false, true, true, None), Answer::Accept, "asked for here");
        assert_eq!(answer(&o, false, false, false, Some(KEEP_FREE + 100)), Answer::Accept);
        assert_eq!(answer(&o, false, false, false, Some(KEEP_FREE + 99)), Answer::Refuse("noRoom"));
        assert_eq!(answer(&o, true, false, false, None), Answer::Refuse("busy"));
        assert_eq!(answer(&offered((0..501).map(|i| file(i, 1)).collect()), false, false, true, None), Answer::Refuse("tooMany"));
    }

    #[test]
    fn a_receiver_takes_the_parts_in_order_and_nothing_else() {
        let mut r = Receiver::new(offered(vec![file(1, 5), file(2, 0)]), 0.0);
        let part = |id, offset, bytes: &[u8]| FileChunk { id, total: 5, offset, bytes: bytes.to_vec() };
        assert!(r.part(&part(1, 0, b"abc"), 0.0).is_empty(), "not accepted yet");
        assert!(matches!(r.accept(0.0).as_slice(), [Act::Send(_), Act::Open(0)]));
        assert!(matches!(r.part(&part(1, 0, b"abc"), 1.0).as_slice(), [Act::Write(0), Act::Send(t)] if t.offset == Some(3)));
        r.part(&part(1, 3, b"de"), 1.0);
        assert!(matches!(r.end(&FileTransfer::end(9, 1, "x".into()), 1.0).as_slice(), [Act::Finish(0, _)]));
        assert_eq!(r.finished(Ok("f1".into()), 1.0), [Act::Open(1)]);
        r.end(&FileTransfer::end(9, 2, "x".into()), 1.0);
        let out = r.finished(Ok("f2".into()), 1.0);
        assert!(matches!(out.as_slice(), [Act::Send(t), Act::Completed(k)] if t.op == "done" && k == &["f1", "f2"]));
        for bad in [part(2, 0, b"a"), part(1, 1, b"a"), part(1, 0, b""), part(1, 0, b"abcdef")] {
            let mut r = Receiver::new(offered(vec![file(1, 5)]), 0.0);
            r.accept(0.0);
            assert_eq!(r.part(&bad, 0.0)[0], Act::DeletePartials, "{bad:?}");
            assert_eq!(r.phase, Phase::Stopped);
        }
        let mut r = Receiver::new(offered(vec![file(1, 5)]), 0.0);
        assert!(r.tick(59.0).is_empty() && !r.tick(60.0).is_empty(), "nobody answered");
        let mut r = Receiver::new(offered(vec![file(1, 5)]), 0.0);
        r.accept(10.0);
        assert!(r.tick(39.0).is_empty() && !r.tick(40.0).is_empty(), "stalled");
    }

    #[test]
    fn a_sender_keeps_to_its_window() {
        let (mut s, o) = Sender::new(3, vec![file(1, CHUNK as u64 * 3), file(2, 0)], None, 0.0);
        assert_eq!(o.op, "offer");
        assert!(s.next(1 << 20).is_none(), "not answered");
        s.answered(&FileTransfer::accepted(3), 0.0);
        let w = 2 * CHUNK as u64;
        assert!(matches!(s.next(w), Some(Act::SendPart { file: 0, offset: 0, count: CHUNK })));
        assert!(s.next(w).is_some());
        assert!(s.next(w).is_none(), "two on their way");
        s.acked(&FileTransfer::ack(3, 1, CHUNK as u64), 1.0);
        assert!(matches!(s.next(w), Some(Act::SendPart { offset, .. }) if offset == w));
        assert_eq!(s.next(w), Some(Act::SendEnd(0)));
        assert_eq!(s.next(w), Some(Act::SendEnd(1)), "an empty file is its end alone");
        assert!(s.next(w).is_none());
        s.acked(&FileTransfer::ack(3, 1, 3 * CHUNK as u64), 1.0);
        assert!(matches!(s.done(&FileTransfer::done(3, vec!["a".into(), "b".into()], "Downloads")).as_slice(), [Act::Completed(_)]));
        // An acknowledgement of what was never sent is a broken peer.
        let (mut s, _) = Sender::new(3, vec![file(1, 10)], None, 0.0);
        s.answered(&FileTransfer::accepted(3), 0.0);
        assert!(!s.acked(&FileTransfer::ack(3, 1, 10), 0.0).is_empty());
        assert_eq!(s.phase, Phase::Stopped);
        let (mut s, _) = Sender::new(3, vec![file(1, 10)], None, 0.0);
        assert!(matches!(s.answered(&FileTransfer::refused(3, "locked"), 0.0).as_slice(), [Act::Ended { reason, by_peer: true }] if reason == "locked"));
    }

    #[test]
    fn the_words() {
        assert_eq!(size_words(1), "1 byte");
        assert_eq!(size_words(999), "999 bytes");
        assert_eq!(size_words(1_500), "1.5 KB");
        assert_eq!(size_words(25_000_000), "25 MB");
        assert_eq!(reason_line("locked", "Mini", None, None), "Mini is locked. Unlock it to send files.");
        assert_eq!(reason_line("aNewOne", "Mini", None, Some("The disk\u{202e} is full.")), "The disk is full.");
        assert_eq!(reason_line("aNewOne", "Mini", None, None), "Mini couldn\u{2019}t take the files.");
        assert!(reason_line_here("noRoom", "Mini", None, None).contains("this computer"));
    }
}
