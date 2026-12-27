//! Whether a screen here shows HDR, as the Wayland compositor says it (`wp_color_manager_v1`): the hello says `hdr` only
//! then, and only then does a Mac send ten bits. Looked at once, at the start, on a connection of its own. Under X11
//! there is no HDR.

use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_output::WlOutput, wl_registry};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_output_v1::WpColorManagementOutputV1,
    wp_color_manager_v1::{TransferFunction, WpColorManagerV1},
    wp_image_description_info_v1::{self as info, WpImageDescriptionInfoV1},
    wp_image_description_v1::{self as desc, WpImageDescriptionV1},
};

static SHOWS: AtomicBool = AtomicBool::new(false);

/// What `look` found.
pub fn shows() -> bool {
    SHOWS.load(Ordering::Relaxed)
}

/// Ask the compositor, half a second at most. `SILL_HDR=0` and `SILL_HDR=1` answer in its place.
pub fn look() -> bool {
    let is = match std::env::var("SILL_HDR").ok().as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => ask().unwrap_or(false),
    };
    SHOWS.store(is, Ordering::Relaxed);
    is
}

/// One screen's own light.
#[derive(Clone, Copy, Debug, Default)]
struct Screen {
    done: bool,
    pq: bool,
    /// Nits: ordinary white, the most the signal carries, and the most the screen gives.
    white: f64,
    most: f64,
    target: f64,
}

impl Screen {
    /// A screen in HDR takes PQ, or goes well past its ordinary white.
    fn hdr(&self) -> bool {
        let most = if self.target > 0.0 { self.target } else { self.most };
        self.done && (self.pq || (self.white > 0.0 && most > 1.5 * self.white))
    }
}

#[derive(Default)]
struct Look {
    manager: Option<WpColorManagerV1>,
    outputs: Vec<WlOutput>,
    screens: Vec<Screen>,
}

fn ask() -> Option<bool> {
    let conn = Connection::connect_to_env().ok()?;
    let mut queue = conn.new_event_queue::<Look>();
    let q = queue.handle();
    conn.display().get_registry(&q, ());
    let end = Instant::now() + Duration::from_millis(500);
    let mut l = Look::default();
    // The registry's own answer, by a sync of its own.
    let synced = std::sync::Arc::new(AtomicBool::new(false));
    conn.display().sync(&q, synced.clone());
    wait(&conn, &mut queue, &mut l, end, |_| synced.load(Ordering::Relaxed))?;
    let manager = l.manager.clone()?;
    l.screens = vec![Screen::default(); l.outputs.len()];
    for (i, o) in l.outputs.clone().iter().enumerate() {
        manager.get_output(o, &q, ()).get_image_description(&q, i);
    }
    let _ = wait(&conn, &mut queue, &mut l, end, |l| l.screens.iter().all(|s| s.done));
    Some(l.screens.iter().any(Screen::hdr))
}

/// Events until `done`; `None` when the time is over or the connection is gone.
fn wait(conn: &Connection, queue: &mut EventQueue<Look>, l: &mut Look, end: Instant, done: impl Fn(&Look) -> bool) -> Option<()> {
    loop {
        queue.dispatch_pending(l).ok()?;
        if done(l) {
            return Some(());
        }
        conn.flush().ok()?;
        let Some(guard) = queue.prepare_read() else { continue };
        let left = end.checked_duration_since(Instant::now())?;
        let fd = guard.connection_fd();
        let mut fds = [rustix::event::PollFd::from_borrowed_fd(fd.as_fd(), rustix::event::PollFlags::IN)];
        let left = rustix::event::Timespec { tv_sec: 0, tv_nsec: left.as_nanos().min(999_999_999) as _ };
        if rustix::event::poll(&mut fds, Some(&left)).ok()? == 0 {
            return None;
        }
        guard.read().ok()?;
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Look {
    fn event(l: &mut Look, reg: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, q: &QueueHandle<Look>) {
        if let wl_registry::Event::Global { name, interface, .. } = e {
            match interface.as_str() {
                "wl_output" => l.outputs.push(reg.bind(name, 1, q, ())),
                "wp_color_manager_v1" => l.manager = Some(reg.bind(name, 1, q, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wayland_client::protocol::wl_callback::WlCallback, std::sync::Arc<AtomicBool>> for Look {
    fn event(_: &mut Look, _: &wayland_client::protocol::wl_callback::WlCallback, _: wayland_client::protocol::wl_callback::Event, done: &std::sync::Arc<AtomicBool>, _: &Connection, _: &QueueHandle<Look>) {
        done.store(true, Ordering::Relaxed);
    }
}

impl Dispatch<WpImageDescriptionV1, usize> for Look {
    fn event(l: &mut Look, d: &WpImageDescriptionV1, e: desc::Event, i: &usize, _: &Connection, q: &QueueHandle<Look>) {
        match e {
            desc::Event::Ready { .. } => {
                d.get_information(q, *i);
            }
            desc::Event::Failed { .. } => l.screens[*i].done = true,
            _ => {}
        }
    }
}

impl Dispatch<WpImageDescriptionInfoV1, usize> for Look {
    fn event(l: &mut Look, _: &WpImageDescriptionInfoV1, e: info::Event, i: &usize, _: &Connection, _: &QueueHandle<Look>) {
        let s = &mut l.screens[*i];
        match e {
            info::Event::Luminances { max_lum, reference_lum, .. } => (s.most, s.white) = (max_lum as f64, reference_lum as f64),
            info::Event::TargetLuminance { max_lum, .. } => s.target = max_lum as f64,
            info::Event::TfNamed { tf } => s.pq = tf.into_result().is_ok_and(|t| t == TransferFunction::St2084Pq),
            info::Event::Done => s.done = true,
            _ => {}
        }
    }

    wayland_client::event_created_child!(Look, WpImageDescriptionInfoV1, []);
}

delegate_noop!(Look: ignore WlOutput);
delegate_noop!(Look: ignore WpColorManagerV1);
delegate_noop!(Look: ignore WpColorManagementOutputV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screen_that_goes_past_white_is_hdr() {
        let s = |pq, white, most, target| Screen { done: true, pq, white, most, target }.hdr();
        assert!(s(true, 203.0, 10_000.0, 0.0));
        assert!(!s(false, 80.0, 80.0, 0.0) && !s(false, 0.0, 0.0, 0.0));
        assert!(s(false, 203.0, 1000.0, 600.0));
        assert!(!s(false, 203.0, 1000.0, 220.0), "a signal of more than the screen gives");
        assert!(!Screen { pq: true, ..Default::default() }.hdr(), "it never answered");
    }
}
