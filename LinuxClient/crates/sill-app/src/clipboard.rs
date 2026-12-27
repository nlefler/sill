//! The local clipboard behind a trait (so tests use a fake) and the worker thread that looks at it and
//! writes to it: a blocking read of the system clipboard must never stall the session task.
//!
//! The pure rules (what is sent, what is not echoed, the rate) are `sill_ui_state::ClipboardSync`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

use sill_ui_state::Clip;

/// RGBA, rows top down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// Most pixels of a clipboard image either way (an 8K screenshot).
const MAX_PIXELS: u64 = 7680 * 4320;

impl Pixels {
    fn sane(&self) -> bool {
        let n = self.w as u64 * self.h as u64;
        n > 0 && n <= MAX_PIXELS && self.rgba.len() as u64 == n * 4
    }

    /// A PNG or JPEG file's pixels.
    fn decode(file: &[u8]) -> Option<Pixels> {
        let mut r = image::ImageReader::new(std::io::Cursor::new(file)).with_guessed_format().ok()?;
        let mut limits = image::Limits::default();
        (limits.max_image_width, limits.max_image_height) = (Some(16_384), Some(16_384));
        limits.max_alloc = Some(MAX_PIXELS * 8);
        r.limits(limits);
        let i = r.decode().ok()?.to_rgba8();
        Some(Pixels { w: i.width(), h: i.height(), rgba: i.into_raw() }).filter(Pixels::sane)
    }

    /// A file of at most `cap` bytes: a PNG when it fits, else a JPEG, smaller until it does.
    fn encode(&self, cap: usize) -> Option<Vec<u8>> {
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_raw(self.w, self.h, self.rgba.clone())?);
        let mut out = vec![];
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).ok()?;
        let mut img = image::DynamicImage::ImageRgb8(if out.len() <= cap { return Some(out) } else { img.to_rgb8() });
        for _ in 0..6 {
            out.clear();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&img).ok()?;
            if out.len() <= cap {
                return Some(out);
            }
            img = img.resize(img.width() * 7 / 10, img.height() * 7 / 10, image::imageops::FilterType::Triangle);
        }
        None
    }
}

pub trait ClipboardBackend: Send + 'static {
    /// The text on the clipboard, `None` when there is none (or it cannot be read).
    fn read_text(&mut self) -> Option<String>;
    fn write_text(&mut self, text: &str) -> bool;
    /// The picture on the clipboard, as pixels.
    fn read_image(&mut self) -> Option<Pixels> {
        None
    }
    fn write_image(&mut self, _: Pixels) -> bool {
        false
    }
}

/// The system clipboard through arboard (Wayland's data-control protocol, or X11). `None` when there is
/// no display to talk to (a test run, a console).
pub fn system() -> Option<Box<dyn ClipboardBackend>> {
    if std::env::var_os("SILL_NO_CLIPBOARD").is_some() {
        return None;
    }
    arboard::Clipboard::new().ok().map(|c| Box::new(Arboard(c)) as Box<dyn ClipboardBackend>)
}

struct Arboard(arboard::Clipboard);
impl ClipboardBackend for Arboard {
    fn read_text(&mut self) -> Option<String> {
        self.0.get_text().ok()
    }
    fn write_text(&mut self, text: &str) -> bool {
        self.0.set_text(text.to_string()).is_ok()
    }
    fn read_image(&mut self) -> Option<Pixels> {
        let i = self.0.get_image().ok()?;
        Some(Pixels { w: i.width as u32, h: i.height as u32, rgba: i.bytes.into_owned() })
    }
    fn write_image(&mut self, p: Pixels) -> bool {
        self.0.set_image(arboard::ImageData { width: p.w as usize, height: p.h as usize, bytes: p.rgba.into() }).is_ok()
    }
}

enum Req {
    /// `Some`: images too, of at most this many bytes.
    Look(Option<usize>),
    Write(Clip),
}

/// The picture last looked at or written, and the file it goes as: a look that finds the same pixels says the
/// same file, so a picture the Mac sent is not taken for a new one, and nothing is encoded twice.
struct Known {
    pixels: Pixels,
    cap: usize,
    clip: Option<Clip>,
}

fn look(backend: &mut dyn ClipboardBackend, images: Option<usize>, known: &mut Option<Known>) -> Option<Clip> {
    if let Some(t) = backend.read_text() {
        return Some(Clip::Text(t));
    }
    let cap = images?;
    let pixels = backend.read_image().filter(Pixels::sane)?;
    match known {
        Some(k) if k.pixels == pixels && (k.cap == cap || k.clip.is_some()) => k.clip.clone(),
        _ => {
            let clip = pixels.encode(cap).map(|f| Clip::Image(Arc::new(f)));
            *known = Some(Known { pixels, cap, clip: clip.clone() });
            clip
        }
    }
}

pub struct ClipboardWorker {
    tx: Sender<Req>,
    busy: Arc<AtomicBool>,
    /// Bumped by each write: a look that began before it is out of date and is dropped.
    generation: Arc<AtomicU64>,
}

impl ClipboardWorker {
    /// `on_look` gets each look's result (`None`: nothing Sill carries), on the worker thread.
    pub fn spawn(mut backend: Box<dyn ClipboardBackend>, on_look: impl Fn(Option<Clip>) + Send + 'static) -> ClipboardWorker {
        let (tx, rx) = channel::<Req>();
        let busy = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let (b, g) = (busy.clone(), generation.clone());
        std::thread::spawn(move || {
            let mut known: Option<Known> = None;
            while let Ok(req) = rx.recv() {
                match req {
                    Req::Look(images) => {
                        let before = g.load(Ordering::SeqCst);
                        let clip = look(backend.as_mut(), images, &mut known);
                        if g.load(Ordering::SeqCst) == before {
                            on_look(clip);
                        }
                        b.store(false, Ordering::SeqCst);
                    }
                    Req::Write(Clip::Text(t)) => {
                        backend.write_text(&t);
                    }
                    Req::Write(Clip::Image(file)) => {
                        if let Some(pixels) = Pixels::decode(&file) {
                            backend.write_image(pixels.clone());
                            known = Some(Known { pixels, cap: 0, clip: Some(Clip::Image(file)) });
                        }
                    }
                }
            }
        });
        ClipboardWorker { tx, busy, generation }
    }

    /// Ask for a look unless one is already under way.
    pub fn look(&self, images: Option<usize>) {
        if !self.busy.swap(true, Ordering::SeqCst) {
            let _ = self.tx.send(Req::Look(images));
        }
    }

    pub fn write(&self, clip: Clip) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let _ = self.tx.send(Req::Write(clip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    struct Fake(Arc<Mutex<Option<String>>>);
    impl ClipboardBackend for Fake {
        fn read_text(&mut self) -> Option<String> {
            self.0.lock().unwrap().clone()
        }
        fn write_text(&mut self, text: &str) -> bool {
            *self.0.lock().unwrap() = Some(text.to_string());
            true
        }
    }

    fn wait_for(f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(3), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn looks_report_and_writes_land() {
        let board = Arc::new(Mutex::new(Some("one".to_string())));
        let seen = Arc::new(Mutex::new(Vec::<Option<Clip>>::new()));
        let s2 = seen.clone();
        let w = ClipboardWorker::spawn(Box::new(Fake(board.clone())), move |t| s2.lock().unwrap().push(t));
        w.look(None);
        wait_for(|| seen.lock().unwrap().len() == 1);
        assert_eq!(seen.lock().unwrap()[0], Some(Clip::Text("one".into())));
        w.write(Clip::Text("two".into()));
        wait_for(|| board.lock().unwrap().as_deref() == Some("two"));
        w.look(None);
        wait_for(|| seen.lock().unwrap().len() == 2);
        assert_eq!(seen.lock().unwrap()[1], Some(Clip::Text("two".into())));
    }

    #[test]
    fn a_look_that_began_before_a_write_is_dropped() {
        struct Slow(Arc<Mutex<Option<String>>>, Arc<AtomicBool>);
        impl ClipboardBackend for Slow {
            fn read_text(&mut self) -> Option<String> {
                let v = self.0.lock().unwrap().clone();
                while !self.1.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                v
            }
            fn write_text(&mut self, _: &str) -> bool {
                true
            }
        }
        let go = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(0));
        let s2 = seen.clone();
        let w = ClipboardWorker::spawn(Box::new(Slow(Arc::new(Mutex::new(Some("old".into()))), go.clone())), move |_| *s2.lock().unwrap() += 1);
        w.look(None);
        std::thread::sleep(Duration::from_millis(30));
        w.write(Clip::Text("new".into()));
        go.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*seen.lock().unwrap(), 0, "the stale look is not reported");
    }

    #[derive(Default)]
    struct Board {
        text: Option<String>,
        image: Option<Pixels>,
    }
    struct Pictures(Arc<Mutex<Board>>);
    impl ClipboardBackend for Pictures {
        fn read_text(&mut self) -> Option<String> {
            self.0.lock().unwrap().text.clone()
        }
        fn write_text(&mut self, text: &str) -> bool {
            *self.0.lock().unwrap() = Board { text: Some(text.into()), image: None };
            true
        }
        fn read_image(&mut self) -> Option<Pixels> {
            self.0.lock().unwrap().image.clone()
        }
        fn write_image(&mut self, p: Pixels) -> bool {
            *self.0.lock().unwrap() = Board { text: None, image: Some(p) };
            true
        }
    }

    #[test]
    fn a_picture_comes_back_as_the_file_it_was_written_from() {
        let board = Arc::new(Mutex::new(Board::default()));
        let p = Pixels { w: 64, h: 32, rgba: (0..64 * 32 * 4).map(|i| if i % 4 == 3 { 255 } else { (i as u32).wrapping_mul(2_654_435_761).rotate_left(15) as u8 }).collect() };
        board.lock().unwrap().image = Some(p.clone());
        let seen = Arc::new(Mutex::new(vec![]));
        let s2 = seen.clone();
        let w = ClipboardWorker::spawn(Box::new(Pictures(board.clone())), move |c| s2.lock().unwrap().push(c));
        w.look(None);
        wait_for(|| seen.lock().unwrap().len() == 1);
        assert_eq!(seen.lock().unwrap()[0], None, "images are not asked for");
        w.look(Some(1 << 20));
        wait_for(|| seen.lock().unwrap().len() == 2);
        let Some(Clip::Image(file)) = seen.lock().unwrap()[1].clone() else { panic!() };
        assert_eq!(Pixels::decode(&file), Some(p.clone()));
        // The Mac's own file, encoded another way, comes back as itself.
        let theirs = Arc::new(Pixels { w: 8, h: 8, rgba: vec![255; 256] }.encode(1 << 20).unwrap());
        w.write(Clip::Image(theirs.clone()));
        wait_for(|| board.lock().unwrap().image.as_ref().is_some_and(|i| i.w == 8));
        w.look(Some(1 << 20));
        wait_for(|| seen.lock().unwrap().len() == 3);
        let Some(Clip::Image(back)) = seen.lock().unwrap()[2].clone() else { panic!() };
        assert!(Arc::ptr_eq(&back, &theirs));
        // Too large as a PNG: a JPEG within the cap. Junk and huge pictures are nothing.
        let small = p.encode(3000).unwrap();
        assert!(small.len() <= 3000 && small.starts_with(&[0xFF, 0xD8]));
        assert_eq!(Pixels::decode(b"junk"), None);
        assert!(!Pixels { w: 10, h: 10, rgba: vec![0; 4] }.sane());
    }
}
