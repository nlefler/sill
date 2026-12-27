//! The panels, drawn with egui over the video: the switcher (the Desktop and the host's windows), the Apps
//! drawer, the host's Settings, the Mac list with pairing, and the status line. The panels read a
//! [`Model`] and emit [`UiIntent`]s; they hold only view state (what is open, what is typed).
//!
//! The video is drawn first by the renderer into the area the panels leave ([`FrameOut::area`]); egui
//! paints on top. Nothing here knows the window system: the app feeds a `RawInput` and paints the result.

use egui::{Color32, RichText};
use sill_proto::{StreamSource, WindowAction, QUALITY_PRESETS};
use sill_ui_state::{AppOrder, ConnState, Model, PrefPick, SettingPick, UiIntent};
use std::collections::HashMap;
use std::sync::Arc;

pub const SIDE_WIDTH: f32 = 240.0;
const THUMB_WIDTH: f32 = 200.0;

/// What is open and what is typed.
pub struct Local {
    pub side_open: bool,
    pub apps_open: bool,
    pub settings_open: bool,
    /// The Mac's menus window, and the path of submenus opened in it (id, title).
    pub menus_window: bool,
    pub menu_path: Vec<(String, String)>,
    /// The Mac list; opens by itself while nothing is connected.
    pub macs_open: bool,
    pub macs_auto: bool,
    pub search: String,
    pub add_address: String,
    pub pair_link: String,
    pub pair_address: String,
    pub pair_code: String,
    pub stats_open: bool,
    pub files_open: bool,
    pub test_open: bool,
    pub test_figures: bool,
    /// F11: the whole screen, and only the picture on it.
    pub fullscreen: bool,
}

impl Default for Local {
    fn default() -> Self {
        Local {
            side_open: true,
            apps_open: false,
            settings_open: false,
            menus_window: false,
            menu_path: vec![],
            macs_open: true,
            macs_auto: true,
            search: String::new(),
            add_address: String::new(),
            pair_link: String::new(),
            pair_address: String::new(),
            pair_code: String::new(),
            stats_open: false,
            files_open: false,
            test_open: false,
            test_figures: false,
            fullscreen: false,
        }
    }
}

pub struct FrameOut {
    pub primitives: Vec<egui::ClippedPrimitive>,
    pub textures: egui::TexturesDelta,
    pub platform: egui::PlatformOutput,
    pub intents: Vec<UiIntent>,
    /// The video area in points (x, y, w, h): what the panels leave of the window.
    pub area: [f32; 4],
    pub pixels_per_point: f32,
    pub repaint_after: std::time::Duration,
}

pub struct Gui {
    pub ctx: egui::Context,
    pub local: Local,
    renderer: Option<egui_wgpu::Renderer>,
    textures: HashMap<u64, egui::TextureHandle>,
    used: Vec<u64>,
}

impl Default for Gui {
    fn default() -> Self {
        Gui::new()
    }
}

impl Gui {
    pub fn new() -> Gui {
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        Gui { ctx, local: Local::default(), renderer: None, textures: HashMap::new(), used: vec![] }
    }

    fn texture(&mut self, img: &Arc<sill_ui_state::switcher::Image>) -> egui::TextureId {
        self.used.push(img.id);
        if let Some(t) = self.textures.get(&img.id) {
            return t.id();
        }
        let ci = egui::ColorImage::from_rgba_unmultiplied([img.w as usize, img.h as usize], &img.rgba);
        let h = self.ctx.load_texture(format!("img{}", img.id), ci, egui::TextureOptions::LINEAR);
        let id = h.id();
        self.textures.insert(img.id, h);
        id
    }

    /// Lay the panels out for one frame.
    pub fn run(&mut self, raw: egui::RawInput, model: &Model) -> FrameOut {
        let mut intents = vec![];
        let mut area = egui::Rect::NOTHING;
        self.used.clear();
        let ctx = self.ctx.clone();
        // Take the view state out so the closure can borrow `self` for textures.
        let mut local = std::mem::take(&mut self.local);
        let out = ctx.run(raw, |ctx| {
            area = self.panels(ctx, model, &mut local, &mut intents);
        });
        self.local = local;
        let used = std::mem::take(&mut self.used);
        self.textures.retain(|id, _| used.contains(id));
        self.used = used;
        let primitives = ctx.tessellate(out.shapes, out.pixels_per_point);
        let vp = out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(std::time::Duration::MAX);
        FrameOut {
            primitives,
            textures: out.textures_delta,
            platform: out.platform_output,
            intents,
            area: [area.min.x, area.min.y, area.width(), area.height()],
            pixels_per_point: out.pixels_per_point,
            repaint_after: vp,
        }
    }

    fn panels(&mut self, ctx: &egui::Context, m: &Model, l: &mut Local, intents: &mut Vec<UiIntent>) -> egui::Rect {
        let connected = m.conn == ConnState::Connected;
        if l.macs_auto {
            l.macs_open = !connected;
        }
        // In full screen the bar and the switcher are away, unless the pointer is at the top edge or a menu is open.
        let at_top = ctx.input(|i| i.pointer.latest_pos().is_some_and(|p| p.y < 3.0));
        let bar_id = egui::Id::new("bar-shown");
        let was = ctx.data(|d| d.get_temp::<bool>(bar_id).unwrap_or(false));
        let over_bar = was && ctx.input(|i| i.pointer.latest_pos().is_some_and(|p| p.y < 40.0));
        let floating = l.fullscreen && connected;
        let show_bar = !floating || at_top || over_bar;
        ctx.data_mut(|d| d.insert_temp(bar_id, floating && show_bar));
        let mut bar = |ui: &mut egui::Ui| {
            ui.horizontal(|ui| {
                if connected && ui.selectable_label(l.side_open, "Windows").clicked() {
                    l.side_open = !l.side_open;
                }
                if connected && ui.selectable_label(l.apps_open, "Apps").clicked() {
                    l.apps_open = !l.apps_open;
                }
                if connected && ui.selectable_label(l.settings_open, "Settings").clicked() {
                    l.settings_open = !l.settings_open;
                }
                if connected && m.menus.is_some() && ui.selectable_label(l.menus_window, "Menus").clicked() {
                    l.menus_window = !l.menus_window;
                    l.menu_path.clear();
                }
                if connected && m.proven && ui.selectable_label(l.files_open, "Files").clicked() {
                    l.files_open = !l.files_open;
                }
                if connected && ui.selectable_label(l.stats_open, "Stats").clicked() {
                    l.stats_open = !l.stats_open;
                }
                if connected {
                    let red = Color32::from_rgb(255, 90, 80);
                    let (label, on) = match m.recording {
                        Some(s) => (RichText::new(format!("\u{23fa} {}:{:02}", s as u64 / 60, s as u64 % 60)).color(red), true),
                        None => (RichText::new("Record"), false),
                    };
                    if ui.selectable_label(on, label).on_hover_text("Record the stream to a file in Videos").clicked() {
                        intents.push(UiIntent::Record(!on));
                    }
                }
                if ui.selectable_label(l.macs_open && !l.macs_auto, "Macs").clicked() {
                    l.macs_auto = false;
                    l.macs_open = !l.macs_open;
                }
                ui.separator();
                let line = m.status_line();
                if m.notice.is_some() {
                    ui.colored_label(Color32::from_rgb(255, 200, 90), line);
                } else {
                    ui.label(line);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if connected {
                        if ui.button("Disconnect").clicked() {
                            intents.push(UiIntent::Disconnect);
                        }
                    } else if matches!(m.conn, ConnState::Reconnecting(_)) {
                        if ui.button("Cancel").clicked() {
                            intents.push(UiIntent::Disconnect);
                        }
                        if ui.button("Try now").clicked() {
                            intents.push(UiIntent::Retry);
                        }
                    }
                    if ui.button(if l.fullscreen { "Leave Full Screen" } else { "Full Screen" }).on_hover_text("F11").clicked() {
                        l.fullscreen = !l.fullscreen;
                    }
                    if let Some(b) = &m.battery {
                        ui.label(RichText::new(format!("Mac {b}")).small().color(Color32::GRAY));
                    }
                });
            });
        };
        if floating {
            // Over the picture, which keeps its place.
            if show_bar {
                egui::Area::new(egui::Id::new("floating-bar")).order(egui::Order::Foreground).fixed_pos([0.0, 0.0]).show(ctx, |ui| {
                    egui::Frame::menu(ui.style()).show(ui, |ui| {
                        ui.set_width(ctx.screen_rect().width() - 16.0);
                        bar(ui)
                    });
                });
            }
        } else {
            egui::TopBottomPanel::top("bar").show(ctx, bar);
        }
        if connected && l.side_open && !l.fullscreen {
            egui::SidePanel::left("switcher").exact_width(SIDE_WIDTH).resizable(false).show(ctx, |ui| self.switcher(ui, m, intents));
        }
        // No CentralPanel: it would count as an egui area and take the pointer from the picture. What the
        // panels leave is the picture's.
        let r = ctx.available_rect();
        {
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::new("cover")));
            let ui = &painter;
            if let Some(c) = &m.cover {
                ui.rect_filled(r, 0.0, Color32::from_black_alpha(235));
                ui.text(r.center() - egui::vec2(0.0, 14.0), egui::Align2::CENTER_CENTER, &c.title, egui::FontId::proportional(24.0), Color32::WHITE);
                if let Some(d) = &c.detail {
                    ui.text(r.center() + egui::vec2(0.0, 18.0), egui::Align2::CENTER_TOP, d, egui::FontId::proportional(14.0), Color32::LIGHT_GRAY);
                }
            } else if let Some(line) = m.picture_line {
                let g = ctx.fonts(|f| f.layout(line.to_string(), egui::FontId::proportional(14.0), Color32::WHITE, (r.width() - 48.0).max(80.0)));
                let at = egui::pos2(r.center().x - g.size().x / 2.0, r.max.y - g.size().y - 20.0);
                ui.rect_filled(egui::Rect::from_min_size(at, g.size()).expand(8.0), 6.0, Color32::from_black_alpha(190));
                ui.galley(at, g, Color32::WHITE);
            } else if !connected {
                ui.rect_filled(r, 0.0, Color32::BLACK);
            }
        }
        if connected && l.apps_open {
            self.apps(ctx, m, l, intents);
        }
        if connected && l.settings_open {
            settings(ctx, m, l, intents);
        }
        if connected && l.menus_window {
            match &m.menus {
                Some(_) => mac_menus(ctx, m, l, intents),
                None => l.menus_window = false,
            }
        }
        files(ctx, m, l, connected, intents);
        connection_test(ctx, m, l, connected, intents);
        if connected && l.stats_open {
            stats(ctx, m, l);
        }
        if l.macs_open {
            self.macs(ctx, m, l, intents);
        }
        r
    }

    fn switcher(&mut self, ui: &mut egui::Ui, m: &Model, intents: &mut Vec<UiIntent>) {
        ui.add_space(4.0);
        if let Some(line) = &m.locked_line {
            ui.label(RichText::new(line).color(Color32::LIGHT_GRAY));
            return;
        }
        let on = m.active == StreamSource::Desktop;
        let d = &m.desktop;
        let mut text = if d.label.is_empty() { "Desktop".to_string() } else { d.label.clone() };
        if let Some(c) = &d.counter {
            text = format!("{text}   {c}");
        }
        let mut r = ui.add_sized([ui.available_width(), 28.0], egui::Button::new(text).selected(on));
        if let Some((at, n)) = d.dots {
            for i in 1..=n {
                let c = egui::pos2(r.rect.max.x - 14.0 - 11.0 * (n - i) as f32, r.rect.center().y);
                if i == at {
                    ui.painter().circle_filled(c, 3.5, Color32::WHITE);
                } else {
                    ui.painter().circle_stroke(c, 3.0, egui::Stroke::new(1.0_f32, Color32::LIGHT_GRAY));
                }
            }
        }
        let hover: Vec<&str> = d.value.as_deref().into_iter().chain(d.hint).collect();
        if !hover.is_empty() {
            r = r.on_hover_text(hover.join("\n"));
        }
        if r.clicked() {
            intents.push(UiIntent::Desktop);
        }
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if m.windows.is_empty() {
                ui.label(RichText::new("No windows open on the Mac.").color(Color32::GRAY));
            }
            for w in &m.windows {
                let active = m.active == StreamSource::Window(w.id);
                let frame = egui::Frame::group(ui.style()).fill(if active { Color32::from_rgb(30, 60, 100) } else { Color32::TRANSPARENT });
                let r = frame
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if let Some(icon) = &w.icon {
                                let id = self.texture(icon);
                                ui.image(egui::load::SizedTexture::new(id, egui::vec2(20.0, 20.0)));
                            }
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&w.title).strong());
                                let state = if w.minimized { " \u{b7} Minimized" } else if w.full_screen { " \u{b7} Full Screen" } else { "" };
                                ui.label(RichText::new(format!("{}{state}", w.app)).small().color(Color32::GRAY));
                            });
                        });
                        if let Some(t) = &w.thumb {
                            let id = self.texture(t);
                            let h = THUMB_WIDTH * t.h as f32 / t.w.max(1) as f32;
                            ui.image(egui::load::SizedTexture::new(id, egui::vec2(THUMB_WIDTH, h.min(150.0))));
                        }
                    })
                    .response
                    .interact(egui::Sense::click());
                if r.clicked() {
                    intents.push(UiIntent::Pick(StreamSource::Window(w.id)));
                }
                r.context_menu(|ui| {
                    let minimize = if w.minimized { "Bring Back" } else { "Minimize" };
                    let full = if w.full_screen { "Exit Full Screen" } else { "Full Screen" };
                    for (label, action) in [("Close", WindowAction::Close), (minimize, WindowAction::Minimize), (full, WindowAction::FullScreen)] {
                        if ui.button(label).clicked() {
                            intents.push(UiIntent::WindowButton { id: w.id, action });
                            ui.close();
                        }
                    }
                });
            }
        });
    }

    fn apps(&mut self, ctx: &egui::Context, m: &Model, l: &mut Local, intents: &mut Vec<UiIntent>) {
        let mut open = l.apps_open;
        egui::Window::new("Apps").open(&mut open).default_width(280.0).default_pos([SIDE_WIDTH + 16.0, 48.0]).show(ctx, |ui| {
            if let Some(line) = &m.locked_line {
                ui.label(line);
                return;
            }
            ui.add(egui::TextEdit::singleline(&mut l.search).hint_text("Search apps"));
            if m.offers.app_dates {
                ui.horizontal(|ui| {
                    for (o, label) in [(AppOrder::Name, "Name"), (AppOrder::Used, "Last used"), (AppOrder::Updated, "Last updated")] {
                        if ui.selectable_label(m.prefs.app_order == o, label).clicked() {
                            intents.push(UiIntent::Pref(PrefPick::AppOrder(o)));
                        }
                    }
                });
            }
            let q = l.search.trim().to_lowercase();
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                for a in m.apps.iter().filter(|a| q.is_empty() || a.name.to_lowercase().contains(&q)) {
                    ui.horizontal(|ui| {
                        if let Some(icon) = &a.icon {
                            let id = self.texture(icon);
                            ui.image(egui::load::SizedTexture::new(id, egui::vec2(20.0, 20.0)));
                        }
                        if ui.button(&a.name).clicked() {
                            intents.push(UiIntent::Launch(a.bundle_id.clone()));
                            l.apps_open = false;
                        }
                        if let Some(w) = window_words(a.windows, a.minimized) {
                            ui.label(RichText::new(w).small().color(Color32::GRAY));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let star = if a.favorite { "\u{2605}" } else { "\u{2606}" };
                            if ui.add(egui::Button::new(star).frame(false)).on_hover_text("Favorite").clicked() {
                                intents.push(UiIntent::Pref(PrefPick::Favorite(a.bundle_id.clone())));
                            }
                        });
                    });
                }
            });
        });
        if !open {
            l.apps_open = false;
        }
    }

    fn macs(&mut self, ctx: &egui::Context, m: &Model, l: &mut Local, intents: &mut Vec<UiIntent>) {
        let mut open = l.macs_open;
        let closable = !l.macs_auto;
        egui::Window::new("Macs").open(&mut open).collapsible(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).default_width(420.0).show(ctx, |ui| {
            if m.macs.is_empty() {
                ui.label(RichText::new("Looking for Macs running Sill...").color(Color32::GRAY));
            }
            for r in &m.macs {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&r.name).strong());
                        let word = r.version.as_ref().map_or_else(|| r.word.clone(), |v| format!("{} \u{b7} {v}", r.word));
                        ui.label(RichText::new(word).small().color(Color32::GRAY));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if r.saved && !r.listed && ui.small_button("Forget").clicked() {
                            intents.push(UiIntent::ForgetMac(r.key.clone()));
                        }
                        if r.needs_pairing {
                            if ui.button("Pair...").clicked() {
                                l.pair_address = r.address.clone().unwrap_or_default();
                            }
                        } else if r.dialable && (r.saved || r.open_door) && ui.button("Connect").clicked() {
                            intents.push(UiIntent::ConnectMac(r.key.clone()));
                        }
                    });
                });
                ui.separator();
            }
            ui.label(RichText::new("Connect by address").strong());
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut l.add_address).hint_text("100.101.102.103 or mac.example.net").desired_width(260.0));
                if ui.button("Connect").clicked() && !l.add_address.trim().is_empty() {
                    intents.push(UiIntent::ConnectAddress(l.add_address.trim().to_string()));
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Pair with a Mac").strong());
            ui.label(RichText::new("On the Mac: Sill > Pair iPhone or iPad. Paste its link, or type its address and the 12-digit code.").small().color(Color32::GRAY));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut l.pair_link).hint_text("sill://pair?...").desired_width(260.0));
                if ui.add_enabled(!m.pairing.busy && !l.pair_link.trim().is_empty(), egui::Button::new("Pair")).clicked() {
                    intents.push(UiIntent::PairLink(l.pair_link.trim().to_string()));
                }
            });
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut l.pair_address).hint_text("address").desired_width(150.0));
                ui.add(egui::TextEdit::singleline(&mut l.pair_code).hint_text("12-digit code").desired_width(110.0));
                if ui.add_enabled(!m.pairing.busy && !l.pair_code.trim().is_empty(), egui::Button::new("Pair")).clicked() {
                    intents.push(UiIntent::PairCode { address: l.pair_address.trim().to_string(), code: l.pair_code.trim().to_string() });
                }
            });
            if m.pairing.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Pairing...");
                });
            }
            if let Some(e) = &m.pairing.error {
                ui.colored_label(Color32::from_rgb(255, 120, 110), e);
            }
            if let Some(d) = &m.pairing.done {
                ui.colored_label(Color32::from_rgb(120, 220, 140), d);
            }
        });
        if !open && closable {
            l.macs_open = false;
        }
    }

    // ------------------------------------------------------------------ painting

    pub fn init_renderer(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        self.renderer = Some(egui_wgpu::Renderer::new(device, format, None, 1, false));
    }

    /// Paint `out` over `view`'s picture (the picture's pass must have been submitted).
    pub fn paint(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, view: &wgpu::TextureView, size_px: (u32, u32), out: &FrameOut) {
        let Some(r) = self.renderer.as_mut() else { return };
        for (id, delta) in &out.textures.set {
            r.update_texture(device, queue, *id, delta);
        }
        let sd = egui_wgpu::ScreenDescriptor { size_in_pixels: [size_px.0, size_px.1], pixels_per_point: out.pixels_per_point };
        let mut enc = device.create_command_encoder(&Default::default());
        let extra = r.update_buffers(device, queue, &mut enc, &out.primitives, &sd);
        {
            let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            let mut pass = pass.forget_lifetime();
            r.render(&mut pass, &out.primitives, &sd);
        }
        queue.submit(extra.into_iter().chain(Some(enc.finish())));
        for id in &out.textures.free {
            r.free_texture(id);
        }
    }
}

fn settings(ctx: &egui::Context, m: &Model, l: &mut Local, intents: &mut Vec<UiIntent>) {
    let mut open = l.settings_open;
    let mac = if m.mac_name.is_empty() { "the Mac".to_string() } else { m.mac_name.clone() };
    let room = (ctx.screen_rect().height() - 120.0).max(200.0);
    egui::Window::new(format!("Settings - {mac}")).open(&mut open).default_width(300.0).anchor(egui::Align2::RIGHT_TOP, [-12.0, 48.0]).vscroll(true).default_height(room).max_height(room).show(ctx, |ui| {
        mac_settings(ui, m, &mac, intents);
        ui.separator();
        ui.label(RichText::new("This computer").heading());
        this_computer(ui, m, &mac, intents);
        if ui.button("Connection Test\u{2026}").clicked() {
            l.test_open = true;
        }
        note(ui, &format!("How well this computer and {mac} connect"));
        if m.gestures {
            ui.label(RichText::new("Trackpad gestures").strong());
            ui.horizontal_wrapped(|ui| {
                for (name, label) in GESTURES {
                    if ui.button(label).clicked() {
                        intents.push(UiIntent::Gesture { name: name.to_string(), fingers: 3 });
                    }
                }
            });
        }
        if m.offers.special_keys {
            ui.label(RichText::new("Mac keys").strong());
            ui.horizontal_wrapped(|ui| {
                for (name, label) in KEYS {
                    if ui.button(label).clicked() {
                        intents.push(UiIntent::SpecialKey(name));
                    }
                }
            });
        }
    });
    if !open {
        l.settings_open = false;
    }
}

fn mac_settings(ui: &mut egui::Ui, m: &Model, mac: &str, intents: &mut Vec<UiIntent>) {
        let Some(s) = &m.settings else {
            ui.label(format!("Update Sill on {mac} to change its settings from here."));
            return;
        };
        let pending = |f: sill_ui_state::Field| s.pending.contains(&f);
        if let Some(run) = &s.running {
            ui.label(RichText::new(run).color(Color32::LIGHT_GRAY));
        }
        ui.add_space(4.0);
        ui.label(RichText::new("Quality").strong());
        ui.horizontal_wrapped(|ui| {
            for (name, bitrate) in QUALITY_PRESETS {
                if ui.selectable_label(s.shown.bitrate == bitrate, name).clicked() {
                    intents.push(UiIntent::Setting(SettingPick::Quality(bitrate)));
                }
            }
            if pending(sill_ui_state::Field::Bitrate) {
                ui.spinner();
            }
        });
        if !QUALITY_PRESETS.iter().any(|p| p.1 == s.shown.bitrate) {
            ui.label(RichText::new(format!("Custom: {} Mbps", s.shown.bitrate / 1_000_000)).small());
        }
        ui.label(RichText::new("Frame rate").strong());
        ui.horizontal(|ui| {
            for fps in s.frame_rates.iter().copied() {
                if ui.selectable_label(s.shown.max_fps == fps, format!("{fps} fps")).clicked() {
                    intents.push(UiIntent::Setting(SettingPick::FrameRate(fps)));
                }
            }
            if pending(sill_ui_state::Field::MaxFps) {
                ui.spinner();
            }
        });
        ui.label(RichText::new("Resolution").strong());
        ui.horizontal(|ui| {
            for (name, scale) in [("Retina", 2.0), ("Standard", 1.0)] {
                if ui.selectable_label(s.shown.capture_scale == scale, name).clicked() {
                    intents.push(UiIntent::Setting(SettingPick::Scale(scale)));
                }
            }
            if pending(sill_ui_state::Field::CaptureScale) {
                ui.spinner();
            }
        });
        ui.add_space(4.0);
        let mut speed = s.shown.prioritize_speed;
        if ui.checkbox(&mut speed, "Prioritize speed").changed() {
            intents.push(UiIntent::Setting(SettingPick::PrioritizeSpeed(speed)));
        }
        let mut vd = s.shown.virtual_display;
        let r = ui.add_enabled(s.virtual_display_available || vd, egui::Checkbox::new(&mut vd, "Virtual Display"));
        if r.changed() {
            intents.push(UiIntent::Setting(SettingPick::VirtualDisplay(vd)));
        }
        if let (false, Some(note)) = (s.virtual_display_available, &s.virtual_display_note) {
            ui.label(RichText::new(note).small().color(Color32::GRAY));
        }
        if let Some(on) = s.shown.fill_picture {
            let mut v = on;
            if ui.checkbox(&mut v, "Fill the Picture").changed() {
                intents.push(UiIntent::Setting(SettingPick::FillPicture(v)));
            }
            note(ui, if on { "When an app can\u{2019}t make its window as small as the picture, the window gets wider or taller to fill it. The text stays the same size." } else { "An app that can\u{2019}t make its window as small as the picture shows black bars around it." });
        }
        if let (Some(v), Some(on)) = (&s.virtual_desktop, s.shown.virtual_desktop) {
            let mut want = on;
            if ui.add_enabled(!s.unpaired && (v.available || on), egui::Checkbox::new(&mut want, "Virtual Desktop")).changed() {
                intents.push(UiIntent::Setting(SettingPick::VirtualDesktop(want)));
            }
            note(ui, &virtual_desktop_words(v, on, s.unpaired, mac));
        }
        if let Some(on) = &s.shown.hdr {
            let on = on != "off";
            ui.label(RichText::new("Color").strong());
            ui.add_enabled_ui(!s.unpaired && (s.hdr_offered || on), |ui| {
                ui.horizontal(|ui| {
                    for (name, v) in [("SDR", false), ("HDR", true)] {
                        if ui.selectable_label(on == v, name).clicked() && on != v {
                            intents.push(UiIntent::Setting(SettingPick::Hdr(v)));
                        }
                    }
                    if pending(sill_ui_state::Field::Hdr) {
                        ui.spinner();
                    }
                });
            });
            note(ui, &format!("HDR shows brighter highlights in HDR videos, photos and games. It works on the Virtual Desktop and on any screen of {mac} that\u{2019}s HDR, with its windows. SDR is the standard picture."));
            if let (true, Some(d)) = (on, &s.hdr_without) {
                let d = if d.is_empty() { "A connected device" } else { d };
                note(ui, &format!("{d} can\u{2019}t show HDR, so every device gets SDR while it\u{2019}s connected."));
            }
        }
        let mut sound = s.shown.send_audio == Some(true);
        if ui.add_enabled(s.shown.send_audio.is_some(), egui::Checkbox::new(&mut sound, "Send Audio")).changed() {
            intents.push(UiIntent::Setting(SettingPick::SendAudio(sound)));
        }
        note(ui, &audio_words(s.shown.send_audio, m.prefs.mute_sound, mac));
        if let (Some(true), Some(t)) = (s.shown.send_audio, &s.audio_note) {
            note(ui, t);
        }
        if let (Some(true), Some(t)) = (s.shown.send_audio, &m.sound_trouble) {
            ui.colored_label(Color32::from_rgb(255, 200, 90), t);
        }
        if s.software_encoder {
            ui.label(RichText::new(format!("{mac}\u{2019}s hardware encoder is busy or not responding, so streams run at up to 60 fps at Standard.")).small().color(Color32::from_rgb(255, 200, 90)));
        }
        if !s.persistent {
            ui.label(RichText::new("These last until Sill quits on the Mac.").small().color(Color32::GRAY));
        }
}

/// The six gestures the Mac takes (kind 28) and what each does by default on the Mac.
const GESTURES: [(&str, &str); 6] = [
    ("swipeUp", "Mission Control"),
    ("swipeDown", "App Exposé"),
    ("swipeLeft", "Space right"),
    ("swipeRight", "Space left"),
    ("pinch", "Show Desktop"),
    ("spread", "Apps"),
];

/// The Mac's menu bar as a window: the top level in a row, the opened menu's items below (a submenu
/// opens in place, a crumb goes back), a leaf is pressed on the Mac and the window folds.
fn mac_menus(ctx: &egui::Context, m: &Model, l: &mut Local, intents: &mut Vec<UiIntent>) {
    let Some(menus) = &m.menus else { return };
    let mut open = true;
    let title = if menus.app.is_empty() { "Menus".to_string() } else { format!("{} menus", menus.app) };
    egui::Window::new(title).id(egui::Id::new("mac-menus")).open(&mut open).collapsible(false).default_pos([SIDE_WIDTH + 16.0, 48.0]).default_width(280.0).show(ctx, |ui| {
        ui.horizontal_wrapped(|ui| {
            for it in &menus.top {
                let (Some(id), Some(t)) = (&it.id, &it.title) else { continue };
                let on = l.menu_path.first().is_some_and(|p| &p.0 == id);
                if ui.add_enabled(it.enabled != Some(false), egui::Button::selectable(on, t)).clicked() {
                    l.menu_path = vec![(id.clone(), t.clone())];
                    intents.push(UiIntent::OpenMenu { id: id.clone(), title: t.clone() });
                }
            }
        });
        if let Some(n) = &menus.note {
            ui.colored_label(Color32::from_rgb(255, 200, 90), n);
        }
        let Some((cur, _)) = l.menu_path.last().cloned() else { return };
        ui.separator();
        if l.menu_path.len() > 1 {
            let trail: Vec<&str> = l.menu_path.iter().map(|p| p.1.as_str()).collect();
            if ui.small_button(format!("\u{2039} {}", trail.join(" \u{203a} "))).clicked() {
                l.menu_path.pop();
            }
        }
        let Some(items) = menus.submenus.get(&cur) else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Asking the Mac\u{2026}");
            });
            return;
        };
        let mut pressed = false;
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            for it in items {
                if it.separator == Some(true) {
                    ui.separator();
                    continue;
                }
                let (Some(id), Some(t)) = (&it.id, &it.title) else { continue };
                let mark = it.mark.as_deref().unwrap_or("");
                let label = if it.submenu == Some(true) { format!("{mark} {t}  \u{203a}") } else { format!("{mark} {t}") };
                ui.horizontal(|ui| {
                    let r = ui.add_enabled(it.enabled != Some(false), egui::Button::new(label.trim()).frame(false));
                    if let Some(k) = &it.key {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(k).small().color(Color32::GRAY)));
                    }
                    if r.clicked() {
                        if it.submenu == Some(true) {
                            l.menu_path.push((id.clone(), t.clone()));
                            intents.push(UiIntent::OpenMenu { id: id.clone(), title: t.clone() });
                        } else {
                            intents.push(UiIntent::PressMenu { id: id.clone(), title: t.clone() });
                            pressed = true;
                        }
                    }
                });
            }
        });
        if pressed {
            l.menu_path.clear();
        }
    });
    if !open {
        l.menus_window = false;
        l.menu_path.clear();
    }
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).small().color(Color32::GRAY));
}

/// The function row's icon keys that a PC keyboard often lacks or the desktop keeps for itself.
const KEYS: [(&str, &str); 10] = {
    use sill_proto::special_keys as k;
    [
        (k::MISSION_CONTROL, "Mission Control"),
        (k::SPOTLIGHT, "Spotlight"),
        (k::REWIND, "Previous"),
        (k::PLAY_PAUSE, "Play/Pause"),
        (k::FAST_FORWARD, "Next"),
        (k::MUTE, "Mute"),
        (k::VOLUME_DOWN, "Volume \u{2212}"),
        (k::VOLUME_UP, "Volume +"),
        (k::BRIGHTNESS_DOWN, "Brightness \u{2212}"),
        (k::BRIGHTNESS_UP, "Brightness +"),
    ]
};

/// An app's open windows, in the Apps list.
fn window_words(windows: usize, minimized: usize) -> Option<String> {
    Some(match (windows, minimized) {
        (0, _) => return None,
        (1, 1) => "Minimized".into(),
        (n, m) if n == m => format!("{n} minimized"),
        (1, _) => "1 window".into(),
        (n, _) => format!("{n} windows"),
    })
}

fn virtual_desktop_words(v: &sill_proto::VirtualDesktopState, on: bool, unpaired: bool, mac: &str) -> String {
    if unpaired {
        return format!("Only a device paired with {mac} can change this.");
    }
    if let (false, Some(why)) = (v.available, &v.note) {
        return sill_net::safetext::label(why, 300);
    }
    if !on {
        return format!("A desktop of its own for your devices, after {mac}\u{2019}s screens. Turning it on shows it.");
    }
    let size = v.points().map(|(w, h)| {
        let hz = v.hz.map(|hz| format!(" at {hz} Hz")).unwrap_or_default();
        format!(" Its size: {w} \u{d7} {h}{hz}.")
    });
    format!("Tap Desktop to step to it. It is here only while a device shows it.{}", size.unwrap_or_default())
}

fn audio_words(on: Option<bool>, muted: bool, mac: &str) -> String {
    let first = match on {
        Some(true) => format!("Beta. Every connected device hears what streams, and {mac} keeps playing it too."),
        Some(false) => format!("Beta. Turn this on to hear what streams on every connected device; {mac} keeps playing it too."),
        None => return format!("Beta. Update Sill on {mac} to hear its sound on this computer."),
    };
    let mute = format!(" Mute silences it on this computer alone; {mac} keeps sending and playing it.");
    first + &mute + if muted { " This computer is muted." } else { "" }
}

/// This computer's own switches: kept here, never the Mac's settings.
fn this_computer(ui: &mut egui::Ui, m: &Model, mac: &str, intents: &mut Vec<UiIntent>) {
    let p = &m.prefs;
    if m.clipboard.offered {
        pref(ui, m.clipboard.on, true, "Share clipboard with the Mac", PrefPick::ShareClipboard, intents);
        note(ui, "Text you copy here can be pasted on the Mac, and the other way round.");
        if m.clipboard.offers_images {
            ui.indent("images", |ui| pref(ui, m.clipboard.images, m.clipboard.on, "Include images", PrefPick::ClipboardImages, intents));
        }
    } else if !m.proven {
        note(ui, &format!("Pair with {mac} to share the clipboard and files."));
    }
    pref(ui, p.mute_sound, true, "Mute the Mac\u{2019}s sound here", PrefPick::MuteSound, intents);
    if let Some(r) = &m.microphone {
        share(ui, r, "Share Microphone", UiIntent::ShareMicrophone, intents);
    }
    if let Some(r) = &m.camera {
        share(ui, r, "Share Camera (beta)", UiIntent::ShareCamera, intents);
        if r.on {
            ui.indent("mirror", |ui| pref(ui, p.mirror_camera, true, "Mirror Camera", PrefPick::MirrorCamera, intents));
        }
    }
    if m.offers.native_touch {
        pref(ui, p.native_touch, true, "Native Touch", PrefPick::NativeTouch, intents);
        note(ui, &if p.native_touch {
            format!("On a touchscreen, apps on {mac} feel your fingers as touches and decide what they do.")
        } else {
            "On a touchscreen, tap what you want to click, drag to scroll, touch and hold then drag to drag, and touch and hold to right-click.".into()
        });
    }
    let needs_newer = format!("Needs a newer Sill for Mac on {mac}.");
    pref(ui, p.bring_to_desktop, m.offers.desktop_pick, "Bring Windows to the Desktop", PrefPick::BringToDesktop, intents);
    if !m.offers.desktop_pick {
        note(ui, &needs_newer);
    } else {
        note(ui, match (p.bring_to_desktop, p.bring_fill) {
            (false, _) => "A window or app you pick shows by itself. Turn this on to bring it to the Desktop you\u{2019}re showing instead.",
            (true, true) => "A window or app you pick comes to the Desktop you\u{2019}re showing, in front and filling it; the menu bar and Dock stay in view.",
            (true, false) => "A window or app you pick comes to the Desktop you\u{2019}re showing, in front, at its own size.",
        });
        ui.indent("fill", |ui| pref(ui, p.bring_fill, p.bring_to_desktop, "Fill the Desktop", PrefPick::BringFill, intents));
    }
    pref(ui, p.start_on_virtual, m.offers.desktop_start, "Start on the Virtual Desktop", PrefPick::StartOnVirtual, intents);
    note(ui, if m.offers.desktop_start { "From the next connection on." } else { &needs_newer });
    pref(ui, p.game_controllers, true, "Game Controller", PrefPick::GameControllers, intents);
    note(ui, &m.pads_note);
    pref(ui, p.ask_before_files, true, "Ask before saving files from the Mac", PrefPick::AskBeforeFiles, intents);
    pref(ui, p.sync_folder, true, "Sync the Sill Folder", PrefPick::SyncFolder, intents);
    note(ui, &sill_ui_state::sync::line(&m.sync, mac, "~/Sill Folder"));
}

fn pref(ui: &mut egui::Ui, on: bool, enabled: bool, label: &str, pick: fn(bool) -> PrefPick, intents: &mut Vec<UiIntent>) {
    let mut v = on;
    if ui.add_enabled(enabled, egui::Checkbox::new(&mut v, label)).changed() {
        intents.push(UiIntent::Pref(pick(v)));
    }
}

fn share(ui: &mut egui::Ui, r: &sill_ui_state::ShareRow, label: &str, set: fn(bool) -> UiIntent, intents: &mut Vec<UiIntent>) {
    let mut v = r.on;
    ui.horizontal(|ui| {
        if ui.add_enabled(r.enabled, egui::Checkbox::new(&mut v, label)).changed() {
            intents.push(set(v));
        }
        if r.live {
            ui.colored_label(Color32::from_rgb(120, 220, 140), "\u{23fa} in use");
        }
    });
    note(ui, &r.note);
}

/// The Connection Test: start, how it goes, and what came of the last one.
fn connection_test(ctx: &egui::Context, m: &Model, l: &mut Local, connected: bool, intents: &mut Vec<UiIntent>) {
    use sill_ui_state::conntest as t;
    if !l.test_open || !connected {
        return;
    }
    let mac = if m.mac_name.is_empty() { "the Mac" } else { &m.mac_name };
    let v = t::Viewer::here(mac);
    let room = (ctx.screen_rect().height() - 120.0).max(200.0);
    let colour = |x: Option<t::Verdict>| match x {
        Some(t::Verdict::Good) => Color32::from_rgb(120, 220, 140),
        Some(t::Verdict::Fair) => Color32::from_rgb(255, 200, 90),
        Some(t::Verdict::Poor) => Color32::from_rgb(255, 120, 110),
        None => Color32::GRAY,
    };
    egui::Window::new("Connection Test").open(&mut l.test_open).collapsible(false).default_width(380.0).default_pos([SIDE_WIDTH + 32.0, 60.0]).vscroll(true).max_height(room).show(ctx, |ui| {
        if let Some(live) = &m.test.live {
            for s in &live.steps {
                ui.horizontal(|ui| {
                    ui.label(v.step(*s));
                    match live.said.iter().find(|x| x.0 == *s) {
                        Some((_, words)) => _ = ui.label(RichText::new(words).color(Color32::LIGHT_GRAY)),
                        None if live.step == *s => _ = ui.spinner(),
                        None => {}
                    }
                });
            }
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.0), egui::Sense::hover());
            let top = live.curve.iter().copied().fold(1.0, f32::max);
            let step = rect.width() / live.curve.len().max(40) as f32;
            let points = live.curve.iter().enumerate().map(|(i, y)| egui::pos2(rect.left() + i as f32 * step, rect.bottom() - y / top * rect.height())).collect();
            ui.painter().line(points, egui::Stroke::new(1.5_f32, Color32::from_rgb(120, 180, 255)));
            ui.horizontal(|ui| {
                if ui.button("Stop").clicked() {
                    intents.push(UiIntent::ConnectionTest(false));
                }
                ui.label(t::seconds_left(live.left));
            });
            note(ui, &t::running_note(mac));
            return;
        }
        if let Some(r) = &m.test.report {
            ui.label(RichText::new(t::headline(r)).heading().color(colour(t::overall(r).map(|o| o.0))));
            ui.label(t::answer(r, &v));
            for p in t::PARTS {
                let x = t::verdict(p, r);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(v.part(p)).strong());
                    ui.colored_label(colour(x), t::word(x));
                });
                note(ui, &t::line(p, r, &v));
            }
            let todo = t::advice(r, &v);
            if !todo.is_empty() {
                ui.separator();
                ui.label(RichText::new("What to Do").strong());
                todo.iter().for_each(|a| _ = ui.label(a));
            }
            ui.separator();
            ui.checkbox(&mut l.test_figures, "All Figures");
            if l.test_figures {
                for (p, rows) in t::figures(r, &v) {
                    ui.label(RichText::new(v.part(p)).strong());
                    egui::Grid::new(("figures", p as u8)).num_columns(2).show(ui, |ui| {
                        for (name, value) in rows {
                            ui.label(RichText::new(name).small().color(Color32::GRAY));
                            ui.label(RichText::new(value).small());
                            ui.end_row();
                        }
                    });
                }
            }
        }
        ui.horizontal(|ui| {
            let label = if m.test.report.is_some() { "Test Again" } else { "Start Test" };
            if ui.button(label).clicked() {
                intents.push(UiIntent::ConnectionTest(true));
            }
            if m.test.report.is_some() && ui.button("Copy Results").on_hover_text(t::COPY_NOTE).clicked() {
                intents.push(UiIntent::CopyTest);
            }
        });
        note(ui, &t::start_note(m.away, !m.offers.connection_test, mac));
    });
}

/// The Files window; what the Mac offers shows whether or not it is open.
fn files(ctx: &egui::Context, m: &Model, l: &mut Local, connected: bool, intents: &mut Vec<UiIntent>) {
    let f = &m.files;
    if !connected || !(l.files_open || f.offered.is_some() || f.moving.is_some()) {
        return;
    }
    let mac = if m.mac_name.is_empty() { "the Mac" } else { &m.mac_name };
    let mut open = true;
    egui::Window::new("Files").open(&mut open).collapsible(false).default_width(300.0).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -12.0]).show(ctx, |ui| {
        if let Some(line) = &f.offered {
            ui.label(line);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    intents.push(UiIntent::AnswerFiles(true));
                }
                if ui.button("Decline").clicked() {
                    intents.push(UiIntent::AnswerFiles(false));
                }
            });
        }
        if let Some((line, part)) = &f.moving {
            ui.label(line);
            ui.add(egui::ProgressBar::new(*part).show_percentage());
            if ui.button("Cancel").clicked() {
                intents.push(UiIntent::CancelFiles);
            }
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(f.sends, egui::Button::new("Send Files\u{2026}")).clicked() {
                intents.push(UiIntent::ChooseFiles);
            }
            if ui.add_enabled(f.gets, egui::Button::new(format!("Get Files from {mac}\u{2026}"))).clicked() {
                intents.push(UiIntent::GetFiles);
            }
        });
        if let Some(n) = &f.note {
            note(ui, n);
        } else if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            // winit brings no drops on Wayland.
            note(ui, "Files dropped on this window are sent, too.");
        }
    });
    if !open {
        l.files_open = false;
    }
}

/// The Mac's side of the stream, a line a group; what it does not say is left out.
pub fn mac_stats_lines(s: &sill_proto::MacStats) -> Vec<String> {
    let word = |w: &str| sill_net::safetext::label(w, 40);
    let mut out = vec![];
    let mut line = |label: &str, parts: Vec<Option<String>>| {
        let p: Vec<String> = parts.into_iter().flatten().collect();
        if !p.is_empty() {
            out.push(format!("{label}: {}", p.join(", ")));
        }
    };
    line("mac", vec![s.model.as_deref().map(word), s.mac_os.as_deref().map(|v| format!("macOS {}", word(v)))]);
    let held = s.held_by.as_deref().map(|h| match h {
        "display" => s.display_hz.map_or("held by its display".into(), |hz| format!("held by its {hz} Hz display")),
        "software" => "held by the software encoder".into(),
        _ => "held by its limit".to_string(),
    });
    line("captured", vec![s.captured.map(|n| format!("{n} fps")), s.asked.map(|n| format!("asked {n}")), held]);
    let ms = |avg: Option<f64>, max: Option<f64>| avg.map(|a| max.map_or(format!("{a:.1} ms"), |m| format!("{a:.1}/{m:.1} ms")));
    line("encoded", vec![s.encoded.map(|n| format!("{n} fps")), s.skipped.map(|n| format!("{n} skipped")), ms(s.encode_ms, s.encode_max_ms), s.encoder.as_deref().map(word)]);
    line("sent", vec![s.sent.map(|n| format!("{n} fps")), s.dropped.map(|n| format!("{n} dropped")), ms(s.age_ms, s.age_max_ms).map(|a| format!("age {a}")), s.asked_mbps.map(|n| format!("up to {n} Mbps"))]);
    let link = s.link.as_deref().map(|l| match l {
        "cable" => "cable".into(),
        "ethernet" => "Ethernet".into(),
        "wifi" => "Wi-Fi".into(),
        "direct" => "Direct Wireless".into(),
        other => word(other),
    });
    line("link", vec![link, s.link_mbps.map(|n| format!("{n} Mbps"))]);
    out
}

fn stats(ctx: &egui::Context, m: &Model, l: &mut Local) {
    let mut open = true;
    egui::Window::new("Stats").open(&mut open).default_width(300.0).default_pos([SIDE_WIDTH + 16.0, 48.0]).show(ctx, |ui| {
        match (&m.mac_stats, m.offers.stats) {
            (Some(s), _) => {
                for line in mac_stats_lines(s) {
                    ui.label(RichText::new(line).monospace());
                }
            }
            (None, true) => {
                ui.spinner();
            }
            (None, false) => note(ui, "This Mac\u{2019}s Sill does not share its stats. F3 shows this computer\u{2019}s."),
        }
        note(ui, "F3 shows this computer\u{2019}s side over the picture.");
    });
    if !open {
        l.stats_open = false;
    }
}
