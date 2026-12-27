//! A session over one TLS connection: Hello first, a reader that turns bytes into [`Event`]s, a writer
//! fed by a channel, and the timers (ping, stats, liveness). Decisions live in [`crate::policy`].

use crate::identity::Identity;
use crate::pin::Fingerprint;
use crate::policy::{self, GoodbyeOutcome, KeyframeLimiter, StatsWindow};
use crate::probe::TestProbe;
use crate::tls::{self, Alpn, Observed, PinMode};
use sill_proto::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_rustls::TlsConnector;

#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// The floor of the liveness rule (6 s); tests lower it.
    pub min_silence: Duration,
    pub ping_interval: Duration,
    pub connect_timeout: Duration,
}

impl Default for SessionConfig {
    fn default() -> Self {
        SessionConfig {
            min_silence: Duration::from_secs(6),
            ping_interval: Duration::from_millis(250),
            connect_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ConnectOptions {
    pub identity: Identity,
    pub pin: PinMode,
    /// What this device is, in the Hello and in stats ("Linux PC"): never a name, since any Mac hears it.
    pub device: String,
    /// This computer's own name: goes to a proven Mac only.
    pub name: Option<String>,
    /// The pin is a saved Mac's: the key proves it is a Mac this device paired with. What is this device's own (its
    /// files, its name, its clipboard's subscription) goes to such a Mac alone, and the like is heard from no other,
    /// whatever a Mac says of itself (iOSClient/MacTrust.swift).
    pub proven: bool,
    /// Start on the Virtual Desktop.
    pub desktop_start: bool,
    /// This computer shows HDR now (its screen, its compositor and its GPU).
    pub hdr: bool,
    pub app_version: String,
    pub build: String,
    pub config: SessionConfig,
}

#[derive(Debug)]
pub enum ConnectError {
    Io(String),
    Timeout,
    /// The Mac presented another key than the pin: nothing was sent.
    PinMismatch { expected: Fingerprint, got: Fingerprint },
    Tls(String),
    Alpn(Option<Vec<u8>>),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectError::Io(e) => write!(f, "connection failed: {e}"),
            ConnectError::Timeout => write!(f, "connection timed out"),
            ConnectError::PinMismatch { .. } => write!(f, "the Mac presented a different key than the one paired"),
            ConnectError::Tls(e) => write!(f, "TLS failed: {e}"),
            ConnectError::Alpn(a) => write!(f, "unexpected ALPN {a:?}"),
        }
    }
}
impl std::error::Error for ConnectError {}

#[derive(Clone, Debug, PartialEq)]
pub enum CloseReason {
    Goodbye(GoodbyeOutcome),
    /// No byte for the liveness timeout.
    Silent,
    /// The peer closed without a goodbye.
    Eof,
    ReadError(String),
    /// The stream broke the rules (a header over its cap); it cannot be resynchronised.
    Protocol(String),
    /// This side closed it.
    Local,
}

impl CloseReason {
    /// Whether the app should redial by itself (M4's schedule decides when).
    pub fn reconnects(&self) -> bool {
        match self {
            CloseReason::Goodbye(g) => g.reconnect,
            CloseReason::Local | CloseReason::Protocol(_) => false,
            CloseReason::Silent | CloseReason::Eof | CloseReason::ReadError(_) => true,
        }
    }
}

#[derive(Debug)]
pub enum Event {
    WindowList(WindowList),
    HostSettings(HostSettingsState),
    /// Kind 18, checked against the session's own handshake key: only `Verified` names the Mac.
    MacInfo(crate::macinfo::MacInfoCheck),
    ParameterSets(ParameterSets),
    Frame { timestamp: f64, is_keyframe: bool, payload: Vec<u8> },
    Thumbnail { window_id: u32, jpeg: Vec<u8> },
    AppIcon { bundle_id: String, png: Vec<u8> },
    AppList(Vec<AppInfo>),
    CursorShape(CursorShape),
    MacPointer(MacPointer),
    /// Kind 58: the Mac's side of the stream, once a second.
    MacStats(MacStats),
    /// Kind 63: the answer to one ask.
    AppDates(AppDates),
    /// Kind 49 and 34, from a proven Mac alone.
    FileTransfer(FileTransfer),
    FileChunk(FileChunk),
    /// Kind 55 type 4.
    PadStatus(PadStatus),
    /// Kind 43, with the Mac's time of its first sample and when it came.
    Audio { message: AudioMessage, stamp: f64, came: Instant },
    /// Kind 46 type 3, from a proven Mac: what it wants of the camera.
    CameraDemand(CameraDemand),
    /// Kind 32 from a proven Mac: its clipboard.
    Clipboard(Clipboard),
    /// Kind 24: a top level, or the answer to one fetch or press.
    MacMenu(MacMenu),
    /// Round trip in seconds.
    Pong(f64),
    Goodbye(GoodbyeOutcome),
    /// A kind this build does not surface (unknown, not yet handled, or its JSON did not decode):
    /// skipped, never fatal. The wire number of an unknown kind is not kept by the decoder.
    Unknown(Kind),
    /// Always the last event.
    Closed(CloseReason),
}

/// What the app can ask of a session.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // a few at a time, never stored
pub enum Command {
    Input(InputEvent),
    SelectSource(StreamSource),
    /// Sent through [`ViewportBounds::held`]; one that cannot be held (no panel yet) sends nothing.
    Viewport(Viewport),
    LaunchApp(String),
    WindowCommand(WindowCommand),
    ChangeSettings(HostSettingsChange),
    /// Kind 32: a subscription, a stop, text or an image. A subscription goes to a proven Mac alone.
    Clipboard(Clipboard),
    /// Kind 27 (no id: the subscription to the top level).
    FetchMenu(FetchMenu),
    /// Kind 25.
    PressMenu(PressMenuItem),
    /// Kind 28.
    Gesture(TrackpadGesture),
    /// Kind 47: the Desktop's next stop.
    NextDisplay,
    /// Kind 54.
    BringToDesktop(BringToDesktop),
    /// Kind 58: subscribe, or stop.
    MacStats(bool),
    /// Kind 63.
    AppDates(AppDatesAsk),
    /// Kind 65.
    Takes(DeviceTakes),
    /// Kinds 49 and 34, to a proven Mac alone.
    FileTransfer(FileTransfer),
    FileChunk(FileChunk),
    /// Kind 55.
    PadStates(PadStates),
    PadList(PadList),
    /// Kind 48, to a proven Mac alone, with the capture time of its first sample.
    Microphone(MicrophoneMessage, f64),
    /// Kind 46, to a proven Mac alone, with its capture time and whether it is a keyframe.
    Camera(CameraMessage, f64, bool),
    /// Kind 57.
    Touches(TouchFrame),
    /// Kind 62.
    TestAsk(TestAsk),
    /// Rate limited to one per 2 s.
    RequestKeyframe,
    Raw(Message),
}

#[derive(Clone)]
pub struct SessionHandle {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    stop: Arc<watch::Sender<bool>>,
    keyframes: Arc<Mutex<KeyframeLimiter>>,
    start: Instant,
    proven: bool,
    extra: Arc<Mutex<StatsExtra>>,
    flow: Arc<Flow>,
    probe: Arc<Mutex<Option<TestProbe>>>,
    local: Option<std::net::IpAddr>,
}

/// Bytes handed to the writer, and bytes the socket took: what camera, microphone and the Connection Test pace by.
#[derive(Debug, Default)]
struct Flow {
    queued: AtomicU64,
    taken: AtomicU64,
}

/// What a stats report carries besides the second's own counts; the app keeps it up to date.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatsExtra {
    pub recording: bool,
    pub shown: Option<i64>,
    pub screen_hz: Option<i64>,
    pub overtaken: Option<i64>,
    pub audio_behind_ms: Option<i64>,
    pub audio_late: Option<i64>,
    pub camera_fps: Option<i64>,
    pub camera_kbps: Option<i64>,
    pub camera_dropped: Option<i64>,
}

/// Whether a clipboard message only subscribes (or stops): neither text nor an image.
fn subscribes(c: &Clipboard) -> bool {
    c.text.is_none() && c.image.is_none()
}

impl SessionHandle {
    /// Whether the Mac at the other end is one this device paired with.
    pub fn proven(&self) -> bool {
        self.proven
    }

    pub fn set_stats_extra(&self, x: StatsExtra) {
        *self.extra.lock().unwrap() = x;
    }

    /// Queue a command; `false` when it was dropped (rate limit, unholdable viewport, closed session, or this
    /// device's own content for a Mac that is not proven).
    pub fn send(&self, c: Command) -> bool {
        match &c {
            Command::FileTransfer(_) | Command::FileChunk(_) | Command::Microphone(..) | Command::Camera(..) if !self.proven => return false,
            Command::Clipboard(c) if !self.proven && subscribes(c) => return false,
            _ => {}
        }
        let msg = match c {
            Command::Input(e) => Message::client(Kind::Input, encode_json(&e)),
            Command::SelectSource(s) => Message::client(Kind::SelectSource, encode_json(&s)),
            Command::Viewport(v) => match ViewportBounds::held(&v) {
                Some(v) => Message::client(Kind::Viewport, encode_json(&v)),
                None => return false,
            },
            Command::LaunchApp(bundle_id) => Message::client(Kind::LaunchApp, encode_json(&LaunchApp { bundle_id })),
            Command::WindowCommand(w) => Message::client(Kind::WindowCommand, encode_json(&w)),
            Command::ChangeSettings(c) => Message::client(Kind::ChangeSettings, encode_json(&c)),
            Command::Clipboard(c) => Message::client(Kind::Clipboard, encode_json(&c)),
            Command::FetchMenu(f) => Message::client(Kind::FetchMenu, encode_json(&f)),
            Command::PressMenu(p) => Message::client(Kind::PressMenuItem, encode_json(&p)),
            Command::Gesture(g) => Message::client(Kind::Gesture, encode_json(&g)),
            Command::NextDisplay => Message::client(Kind::NextDisplay, vec![]),
            Command::BringToDesktop(b) if b.is_valid() => Message::client(Kind::BringToDesktop, encode_json(&b)),
            Command::BringToDesktop(_) => return false,
            Command::MacStats(on) => Message::client(Kind::MacStats, encode_json(&StatsAsk { stop: (!on).then_some(true) })),
            Command::AppDates(a) => Message::client(Kind::AppDates, encode_json(&a)),
            Command::Takes(t) => Message::client(Kind::DeviceTakes, encode_json(&t)),
            Command::FileTransfer(t) => match t.payload() {
                Some(p) => Message::client(Kind::FileTransfer, p),
                None => return false,
            },
            Command::FileChunk(c) => Message::client(Kind::FileChunk, c.encode()),
            Command::PadStates(s) => match s.encode() {
                Some(p) => Message::client(Kind::Gamepad, p),
                None => return false,
            },
            Command::PadList(l) => Message::client(Kind::Gamepad, l.encode()),
            Command::Microphone(m, at) => match m.message(at) {
                Some(m) => m,
                None => return false,
            },
            Command::Camera(c, at, key) => match c.message(at, key) {
                Some(m) => m,
                None => return false,
            },
            Command::Touches(t) => Message::client(Kind::Touches, encode_json(&t)),
            Command::TestAsk(a) => match TestMessage::Ask(a).message() {
                Some(m) => m,
                None => return false,
            },
            Command::RequestKeyframe => {
                if !self.keyframes.lock().unwrap().allow(self.start.elapsed().as_secs_f64()) {
                    return false;
                }
                Message::client(Kind::KeyframeRequest, Vec::new())
            }
            Command::Raw(m) => m,
        };
        self.write(msg.serialize())
    }

    fn write(&self, bytes: Vec<u8>) -> bool {
        self.flow.queued.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        self.tx.send(bytes).is_ok()
    }

    /// This computer's address on the session.
    pub fn local_ip(&self) -> Option<std::net::IpAddr> {
        self.local
    }

    /// Whether the session still takes what is sent.
    pub fn is_open(&self) -> bool {
        !self.tx.is_closed()
    }

    /// Bytes handed over that the socket has not taken yet.
    pub fn unsent(&self) -> u64 {
        self.flow.queued.load(Ordering::Relaxed).saturating_sub(self.taken())
    }

    /// Bytes the socket took since the session began.
    pub fn taken(&self) -> u64 {
        self.flow.taken.load(Ordering::Relaxed)
    }

    /// The session's clock, in seconds.
    pub fn clock(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    /// What a Connection Test hears; `None` once it is over, and then nothing of kind 62 is kept.
    pub fn set_probe(&self, p: Option<TestProbe>) {
        *self.probe.lock().unwrap() = p;
    }

    /// Ask the running test's probe; `None` when none runs.
    pub fn probe<T>(&self, f: impl FnOnce(&mut TestProbe) -> T) -> Option<T> {
        self.probe.lock().unwrap().as_mut().map(f)
    }

    /// One of the running test's own pings.
    pub fn test_ping(&self) {
        let at = self.clock();
        self.probe(|p| p.pinged(at));
        self.write(Message::client(Kind::Ping, policy::ping_payload(at)).serialize());
    }

    /// A piece of the running test's padding: a whole message, `TEST_PIECE` bytes.
    pub fn test_padding(&self, piece: &[u8]) {
        self.write(piece.to_vec());
    }

    /// Whether both are one session's.
    pub fn same(&self, other: &SessionHandle) -> bool {
        Arc::ptr_eq(&self.flow, &other.flow)
    }

    pub fn close(&self) {
        let _ = self.stop.send(true);
    }
}

pub struct Session {
    pub events: mpsc::Receiver<Event>,
    pub handle: SessionHandle,
    /// The Mac's key as the handshake saw it.
    pub mac_fingerprint: Fingerprint,
}

/// A TLS stream to `host:port` with the session's ALPN, handshake finished, nothing sent yet.
/// Pairing (M3) calls this with [`Alpn::Pairing`] and [`PinMode::TrustOnFirstUse`].
pub async fn connect_tls(
    addr: (&str, u16),
    identity: &Identity,
    alpn: Alpn,
    pin: PinMode,
    timeout: Duration,
) -> Result<(tokio_rustls::client::TlsStream<TcpStream>, Fingerprint), ConnectError> {
    let (cfg, observed): (_, Observed) = tls::client_config(identity, alpn, pin.clone()).map_err(ConnectError::Tls)?;
    let work = async {
        let tcp = TcpStream::connect(addr).await.map_err(|e| ConnectError::Io(e.to_string()))?;
        let _ = tcp.set_nodelay(true);
        // What waits to go out waits in this process, where the backlog is seen, and never by megabytes in the kernel's
        // buffer: a key stays quick behind a camera or a file.
        let _ = socket2::SockRef::from(&tcp).set_tcp_notsent_lowat(128 * 1024);
        let name = rustls::pki_types::ServerName::try_from(tls::SNI).expect("static name");
        match TlsConnector::from(cfg).connect(name, tcp).await {
            Ok(s) => Ok(s),
            Err(e) => match (&pin, observed.get()) {
                (PinMode::Pinned(want), Some(got)) if *want != got => {
                    Err(ConnectError::PinMismatch { expected: *want, got })
                }
                _ => Err(ConnectError::Tls(e.to_string())),
            },
        }
    };
    let stream = tokio::time::timeout(timeout, work).await.map_err(|_| ConnectError::Timeout)??;
    let got = stream.get_ref().1.alpn_protocol().map(|a| a.to_vec());
    if got.as_deref() != Some(alpn.wire()) {
        return Err(ConnectError::Alpn(got));
    }
    let fp = observed.get().ok_or_else(|| ConnectError::Tls("no server certificate".into()))?;
    Ok((stream, fp))
}

/// What this device says of itself: each generation only for what the client does.
fn hello(opts: &ConnectOptions) -> Hello {
    Hello {
        app_version: Some(opts.app_version.clone()),
        build: Some(opts.build.clone()),
        protocol: Some(PROTOCOL),
        device: Some(opts.device.clone()),
        stats: Some(1),
        off_console_view: Some(1),
        files: opts.proven.then_some(1),
        name: opts.name.clone().filter(|_| opts.proven),
        desktop_pick: Some(1),
        desktop_start: opts.desktop_start.then_some(1),
        gamepads: Some(1),
        connection_test: Some(1),
        audio: Some(vec![AAC_ELD.into()]),
        sound_rests: Some(1),
        camera: Some(1),
        sync: opts.proven.then_some(2),
        hdr: opts.hdr.then_some(1),
    }
}

pub async fn connect(addr: (&str, u16), opts: ConnectOptions) -> Result<Session, ConnectError> {
    let (stream, fp) =
        connect_tls(addr, &opts.identity, Alpn::Session, opts.pin.clone(), opts.config.connect_timeout).await?;
    let local = stream.get_ref().0.local_addr().ok().map(|a| a.ip());
    let (rd, wr) = tokio::io::split(stream);
    let (tx, wrx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (stop, stop_rx) = watch::channel(false);
    let stop = Arc::new(stop);
    let start = Instant::now();
    let handle = SessionHandle { tx, stop: stop.clone(), keyframes: Arc::default(), start, proven: opts.proven, extra: Arc::default(), flow: Arc::default(), probe: Arc::default(), local };

    // Hello is queued before anything else can be: it is the first message on the wire.
    let hello = hello(&opts);
    handle.write(Message::client(Kind::Hello, encode_json(&hello)).serialize());

    tokio::spawn(writer(wr, wrx, stop_rx.clone(), handle.flow.clone()));
    let (etx, events) = mpsc::channel(1024);
    tokio::spawn(reader(rd, etx, handle.clone(), stop_rx, opts, fp));
    Ok(Session { events, handle, mac_fingerprint: fp })
}

async fn writer<W: tokio::io::AsyncWrite + Unpin>(
    mut wr: W,
    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    mut stop: watch::Receiver<bool>,
    flow: Arc<Flow>,
) {
    loop {
        tokio::select! {
            m = rx.recv() => match m {
                Some(bytes) => {
                    if wr.write_all(&bytes).await.is_err() || wr.flush().await.is_err() { return }
                    flow.taken.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                }
                None => break,
            },
            _ = stop.changed() => break,
        }
    }
    let _ = wr.shutdown().await;
}

fn wall_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// What a message becomes as an event; `None` for ones only liveness cares about, and for a proven Mac's kinds
/// from one that is not.
fn to_event(m: Message, mac_fp: &Fingerprint, proven: bool) -> Option<Event> {
    if !proven && matches!(m.kind, Kind::Clipboard | Kind::FileTransfer | Kind::FileChunk | Kind::Camera) {
        return None;
    }
    let bad = |k| Some(Event::Unknown(k));
    Some(match m.kind {
        Kind::WindowList => json_event(&m, Event::WindowList),
        Kind::HostSettings => json_event(&m, Event::HostSettings),
        Kind::MacInfo => match decode_json::<SignedMacInfo>(&m.payload) {
            Some(s) => Event::MacInfo(crate::macinfo::check(&s, mac_fp)),
            None => return bad(m.kind),
        },
        Kind::MacPointer => json_event(&m, Event::MacPointer),
        Kind::Clipboard => json_event(&m, Event::Clipboard),
        Kind::MacMenu => json_event(&m, Event::MacMenu),
        Kind::MacStats => match MacStats::read(&m.payload) {
            Some(s) => Event::MacStats(s),
            None => return bad(m.kind),
        },
        Kind::AppDates => match AppDates::read(&m.payload) {
            Some(d) => Event::AppDates(d),
            None => return bad(m.kind),
        },
        Kind::FileTransfer => match FileTransfer::read(&m.payload) {
            Some(t) => Event::FileTransfer(t),
            None => return bad(m.kind),
        },
        Kind::FileChunk => match FileChunk::decode(&m.payload) {
            Some(c) => Event::FileChunk(c),
            None => return bad(m.kind),
        },
        // Types 1 to 3 are not a host's, or a later generation's: skipped.
        Kind::Gamepad => match PadStatus::decode(&m.payload) {
            Some(s) => Event::PadStatus(s),
            None => return bad(m.kind),
        },
        Kind::Audio => match AudioMessage::decode(&m.payload) {
            Some(message) => Event::Audio { message, stamp: m.timestamp, came: Instant::now() },
            None => return bad(m.kind),
        },
        // The other types are a device's own.
        Kind::Camera => match CameraMessage::decode(&m.payload) {
            Some(CameraMessage::Demand(d)) => Event::CameraDemand(d),
            _ => return bad(m.kind),
        },
        Kind::AppList => json_event(&m, Event::AppList),
        Kind::ParameterSets => match ParameterSets::decode(&m.payload) {
            Some(p) => Event::ParameterSets(p),
            None => return bad(m.kind),
        },
        Kind::Frame => Event::Frame { timestamp: m.timestamp, is_keyframe: m.is_keyframe, payload: m.payload },
        Kind::Thumbnail => match decode_thumbnail(&m.payload) {
            Some((window_id, jpeg)) => Event::Thumbnail { window_id, jpeg: jpeg.to_vec() },
            None => return bad(m.kind),
        },
        Kind::AppIcon => match decode_icon(&m.payload) {
            Some((b, png)) => Event::AppIcon { bundle_id: b.to_string(), png: png.to_vec() },
            None => return bad(m.kind),
        },
        Kind::CursorShape => match CursorShape::decode(&m.payload) {
            Some(c) => Event::CursorShape(c),
            None => return bad(m.kind),
        },
        // The standard shapes' names (kind 50) come before their pictures (kind 14), which this client draws.
        Kind::Tick | Kind::Pong | Kind::Goodbye | Kind::CursorKind => return None,
        k => Event::Unknown(k),
    })
}

async fn reader<R: tokio::io::AsyncRead + Unpin>(
    mut rd: R,
    etx: mpsc::Sender<Event>,
    handle: SessionHandle,
    mut stop: watch::Receiver<bool>,
    opts: ConnectOptions,
    mac_fp: Fingerprint,
) {
    let reason = run(&mut rd, &etx, &handle, &mut stop, &opts, mac_fp).await;
    let _ = etx.send(Event::Closed(reason)).await;
    // Ends the writer too (it sends close_notify on the way out).
    let _ = handle.stop.send(true);
}

async fn run<R: tokio::io::AsyncRead + Unpin>(
    rd: &mut R,
    etx: &mpsc::Sender<Event>,
    handle: &SessionHandle,
    stop: &mut watch::Receiver<bool>,
    opts: &ConnectOptions,
    mac_fp: Fingerprint,
) -> CloseReason {
    let start = handle.start;
    let clock = || start.elapsed().as_secs_f64();
    let mut dec = Decoder::new(Direction::HostToClient);
    let mut buf = vec![0u8; 64 * 1024];
    let mut window = StatsWindow::default();
    let mut last_worst_rtt = 0.0f64;
    let mut last_rx = Instant::now();
    let mut ping = tokio::time::interval(opts.config.ping_interval);
    let mut stats = tokio::time::interval(Duration::from_secs(1));
    let mut live = tokio::time::interval(Duration::from_millis(50));
    stats.reset();
    loop {
        tokio::select! {
            r = rd.read(&mut buf) => {
                let n = match r {
                    Ok(0) => return CloseReason::Eof,
                    Ok(n) => n,
                    Err(e) => return CloseReason::ReadError(e.to_string()),
                };
                last_rx = Instant::now(); // any byte is a sign of life, even half a frame
                dec.push(&buf[..n]);
                loop {
                    let m = match dec.next_message() {
                        Ok(Some(m)) => m,
                        Ok(None) => break,
                        Err(e) => return CloseReason::Protocol(e.to_string()),
                    };
                    match m.kind {
                        Kind::Pong => {
                            let at = clock();
                            if let Some(rtt) = policy::rtt_from_pong(&m.payload, at) {
                                if let Ok(b) = <[u8; 8]>::try_from(&m.payload[..]) {
                                    handle.probe(|p| p.ponged(f64::from_bits(u64::from_be_bytes(b)), at));
                                }
                                window.rtt(rtt * 1000.0);
                                if etx.send(Event::Pong(rtt)).await.is_err() { return CloseReason::Local }
                            }
                            continue;
                        }
                        Kind::Frame => window.frame(((wall_now() - m.timestamp) * 1000.0).max(0.0)),
                        Kind::ConnectionTest => {
                            if let Some(t) = TestMessage::decode(&m.payload) {
                                handle.probe(|p| p.came(t, clock()));
                            }
                            continue;
                        }
                        Kind::Goodbye => {
                            let g = decode_json::<Goodbye>(&m.payload).unwrap_or(Goodbye {
                                reason: String::new(), message: None, minimum_version: None, reconnect: None,
                            });
                            let out = policy::goodbye_outcome(&g);
                            let _ = etx.send(Event::Goodbye(out.clone())).await;
                            return CloseReason::Goodbye(out);
                        }
                        _ => {}
                    }
                    if let Some(ev) = to_event(m, &mac_fp, opts.proven) {
                        if etx.send(ev).await.is_err() { return CloseReason::Local }
                    }
                }
            }
            _ = ping.tick() => {
                handle.write(Message::client(Kind::Ping, policy::ping_payload(clock())).serialize());
            }
            _ = stats.tick() => {
                if let Some(w) = window.worst_rtt_s() { last_worst_rtt = w; }
                let mut s = window.close(&opts.device);
                let x = *handle.extra.lock().unwrap();
                s.recording = x.recording.then_some(true);
                s.name = opts.name.clone().filter(|_| opts.proven);
                (s.shown, s.screen_hz, s.overtaken) = (x.shown, x.screen_hz, x.overtaken);
                (s.audio_behind_ms, s.audio_late) = (x.audio_behind_ms, x.audio_late);
                (s.camera_fps, s.camera_kbps, s.camera_dropped) = (x.camera_fps, x.camera_kbps, x.camera_dropped);
                handle.write(Message::client(Kind::ClientStats, encode_json(&s)).serialize());
            }
            _ = live.tick() => {
                let worst = window.worst_rtt_s().unwrap_or(0.0).max(last_worst_rtt);
                let limit = policy::liveness_timeout(opts.config.min_silence.as_secs_f64(), worst);
                if last_rx.elapsed().as_secs_f64() > limit { return CloseReason::Silent }
            }
            _ = stop.changed() => return CloseReason::Local,
        }
    }
}

/// A JSON payload as its event, or `Unknown(kind)` when it does not decode (skipped, never fatal).
fn json_event<T: serde::de::DeserializeOwned>(m: &Message, make: fn(T) -> Event) -> Event {
    decode_json(&m.payload).map(make).unwrap_or(Event::Unknown(m.kind))
}
