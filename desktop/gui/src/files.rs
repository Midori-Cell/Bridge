//! The Files page: every file sent to or received from any paired phone or PC, newest first, with who it
//! came from or went to. Pictures and videos also show as a row of tiles on top. Files offered right now
//! can be fetched or declined here, and declined ones stay marked as long as Bridge runs.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use bridge_core::{thumb, Device, Direction, FileRef, NoteKind, Peer, TransferState};
use chrono::{Datelike, Local, NaiveDate};
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Margin, Rect, Response, Sense, Ui, Vec2};

use crate::app::App;
use crate::clock;
use crate::common::size;
use crate::icons::{self, Icon};
use crate::theme::{self, palette, Palette};
use crate::widgets;

/// How often the list is read again from the core (it is also read again right after an action).
const REFRESH: Duration = Duration::from_secs(1);
/// Files read per conversation.
const LIMIT: usize = 20_000;
const ROW_H: f32 = 44.0;
const GAP: f32 = 12.0;
const TILE_GAP: f32 = 10.0;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum DirFilter {
    #[default]
    All,
    Received,
    Sent,
}

#[derive(Clone, PartialEq)]
pub enum State {
    /// Sent or received.
    Done,
    /// Another device wants to send this file (the transfer id); it can be fetched or declined.
    Offered(String),
    /// Being sent or received: the part done.
    Progress(f32),
    Declined(Option<String>),
    /// Waiting, queued, cancelled, failed: said in grey.
    Info(String),
}

#[derive(Clone)]
pub struct Entry {
    /// The file id for a finished file, the transfer id for one that is not.
    pub key: String,
    pub name: String,
    pub size: u64,
    pub ts: f64,
    pub incoming: bool,
    pub device_id: String,
    pub device: String,
    pub phone: bool,
    pub file: Option<FileRef>,
    /// The file is on this PC (checked when the list is read).
    pub here: bool,
    pub thumb: Option<String>,
    pub state: State,
}

impl Entry {
    fn media(&self) -> bool {
        is_media(&self.name) && matches!(self.state, State::Done | State::Offered(_))
    }
    fn path(&self) -> Option<&Path> {
        if !self.here {
            return None;
        }
        self.file.as_ref().and_then(|f| f.local_path.as_deref()).map(Path::new)
    }
    fn picture(&self) -> bool {
        thumb::is_picture_name(&self.name)
    }
}

pub fn is_video_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(lower.rsplit_once('.').map(|(_, e)| e), Some("mp4" | "mov" | "m4v" | "mkv" | "webm" | "avi" | "3gp"))
}

pub fn is_media(name: &str) -> bool {
    thumb::is_picture_name(name) || is_video_name(name)
}

/// What the page remembers between frames: the filters and the list read from the core.
#[derive(Default)]
pub struct FilesView {
    pub device: Option<String>,
    pub dir: DirFilter,
    pub search: String,
    pub media_open: bool,
    pub list: Vec<Entry>,
    built: Option<Instant>,
    /// When a transfer that is not a file yet was first seen, so it can be put in time order.
    first_seen: HashMap<String, f64>,
}

impl FilesView {
    pub fn refresh_soon(&mut self) {
        self.built = None;
    }

    /// Read the list again when it is older than a second.
    pub fn update(&mut self, bridge: &bridge_core::Bridge, phones: &[Device], peers: &[Peer], now: f64) {
        if self.built.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        self.built = Some(Instant::now());
        let mut list = Vec::new();
        let mut add_notes = |notes: Vec<bridge_core::Note>, id: &str, name: &str, phone: bool| {
            for n in notes {
                let Some(f) = n.file else { continue };
                if n.kind != NoteKind::File || n.list_hidden {
                    continue;
                }
                let here = f.local_path.as_deref().is_some_and(|p| Path::new(p).is_file());
                list.push(Entry {
                    key: f.id.clone(),
                    name: f.name.clone(),
                    size: f.size,
                    ts: n.ts,
                    incoming: matches!(f.dir, Direction::ToPc | Direction::FromPeer),
                    device_id: id.to_string(),
                    device: name.to_string(),
                    phone,
                    here,
                    thumb: f.thumb.clone(),
                    file: Some(f),
                    state: State::Done,
                });
            }
        };
        for ph in phones {
            add_notes(bridge.notes(&ph.id, LIMIT), &ph.id, &ph.name, true);
        }
        for pc in peers {
            add_notes(bridge.peer_notes(&pc.id, LIMIT), &pc.id, &pc.name, false);
        }

        // Files that are not finished: offered, running, declined, stopped. A finished one is in the notes.
        let transfers = bridge.transfers();
        self.first_seen.retain(|id, _| transfers.iter().any(|t| &t.id == id));
        for t in transfers {
            if t.dir == Direction::ToPhone || t.state == TransferState::Done {
                continue;
            }
            let (phone, device) = if let Some(ph) = phones.iter().find(|p| p.id == t.device_id) {
                (true, ph.name.clone())
            } else if let Some(pc) = peers.iter().find(|p| p.id == t.device_id) {
                (false, pc.name.clone())
            } else {
                continue;
            };
            let incoming = matches!(t.dir, Direction::ToPc | Direction::FromPeer);
            let state = match t.state {
                TransferState::Offered if incoming => State::Offered(t.id.clone()),
                TransferState::Offered => State::Info("Waiting".into()),
                TransferState::Hashing | TransferState::Active => State::Progress(if t.size == 0 { 0.0 } else { t.done as f32 / t.size as f32 }),
                TransferState::Queued => State::Info("Queued".into()),
                TransferState::Declined => State::Declined(t.error.clone()),
                TransferState::Cancelled => State::Info("Cancelled".into()),
                TransferState::Interrupted => State::Info("Interrupted".into()),
                TransferState::Failed => State::Info("Failed".into()),
                TransferState::Done => continue,
            };
            let ts = *self.first_seen.entry(t.id.clone()).or_insert(now);
            list.push(Entry {
                key: t.id.clone(),
                name: t.name.clone(),
                size: t.size,
                ts,
                incoming,
                device_id: t.device_id.clone(),
                device,
                phone,
                file: None,
                here: false,
                thumb: t.thumb.clone(),
                state,
            });
        }
        // Debug builds only: `BRIDGE_DEBUG_FILES=1` adds a declined and an offered file, to look at them
        // without a second device.
        #[cfg(debug_assertions)]
        if std::env::var("BRIDGE_DEBUG_FILES").is_ok() {
            if let Some(pc) = peers.first() {
                let fake = |key: &str, name: &str, size: u64, state: State| Entry { key: key.into(), name: name.into(), size, ts: now - 1200.0, incoming: true, device_id: pc.id.clone(), device: pc.name.clone(), phone: false, file: None, here: false, thumb: None, state };
                list.push(fake("debug-declined", "project-backup.zip", 2_300_000_000, State::Declined(Some("Declined on this PC".into()))));
                list.push(fake("debug-offered", "IMG_3001.jpg", 4_200_000, State::Offered("debug-offered".into())));
            }
        }
        list.sort_by(|a, b| b.ts.total_cmp(&a.ts));
        self.list = list;
    }

    fn shown(&self) -> Vec<&Entry> {
        let needle = self.search.trim().to_lowercase();
        self.list
            .iter()
            .filter(|e| self.device.as_ref().is_none_or(|d| &e.device_id == d))
            .filter(|e| match self.dir {
                DirFilter::All => true,
                DirFilter::Received => e.incoming,
                DirFilter::Sent => !e.incoming,
            })
            .filter(|e| needle.is_empty() || e.name.to_lowercase().contains(&needle))
            .collect()
    }

    /// Finished files, for the count in the sidebar and the page title.
    pub fn count(&self) -> usize {
        self.list.iter().filter(|e| e.state == State::Done).count()
    }
}

/// A device button: whose files (None: everyone), its icon, its name and how many files.
type Chip = (Option<String>, Option<Icon>, String, Option<usize>);

enum Act {
    Open(Entry),
    Folder(Entry),
    Chat(Entry),
    Accept(String),
    Decline(String),
}

impl App {
    pub(crate) fn files_page(&mut self, ui: &mut Ui, phones: &[Device], peers: &[Peer]) {
        let p = palette(ui);
        let h24 = self.hub.settings().time_24h;
        let mut act = None;
        egui::ScrollArea::vertical().id_salt("files_page").auto_shrink([false, false]).show(ui, |ui| {
            // room for the scroll bar on the right
            ui.set_max_width(ui.available_width() - 14.0);
            ui.spacing_mut().item_spacing.y = 14.0;
            // title line
            ui.horizontal(|ui| {
                widgets::title(ui, "Files");
                ui.add_space(4.0);
                let done: Vec<&Entry> = self.files.list.iter().filter(|e| e.state == State::Done).collect();
                let total: u64 = done.iter().map(|e| e.size).sum();
                let files = if done.len() == 1 { "1 file".to_string() } else { format!("{} files", done.len()) };
                ui.label(egui::RichText::new(format!("{files}  |  {}", size(total))).color(p.label2));
                widgets::trailing(ui, |ui| {
                    if widgets::plain(ui, "Open inbox folder").clicked() {
                        self.hub.open_inbox();
                    }
                });
            });

            self.device_chips(ui, &p, phones, peers);
            self.filter_row(ui, &p);

            let shown: Vec<Entry> = self.files.shown().into_iter().cloned().collect();
            if self.files.list.is_empty() {
                widgets::grouped(ui, |g| g.row(|ui| widgets::footnote(ui, "No files yet. Files you send to or get from any phone or PC show up here.")));
                return;
            }
            let media: Vec<&Entry> = shown.iter().filter(|e| e.media()).collect();
            if !media.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(2.0);
                    ui.label(egui::RichText::new(format!("MEDIA {}", media.len())).small().strong().color(p.label2));
                });
                if let Some(a) = self.media_grid(ui, &p, &media, h24) {
                    act = Some(a);
                }
            }
            if shown.is_empty() {
                widgets::grouped(ui, |g| g.row(|ui| widgets::footnote(ui, "No files match.")));
            } else if let Some(a) = table(ui, &p, &shown, h24) {
                act = Some(a);
            }
            ui.add_space(12.0);
        });

        match act {
            Some(Act::Open(e)) => {
                if let Some(f) = &e.file {
                    // oldest first, like the chat: the right arrow goes to the newer picture
                    let pictures: Vec<FileRef> = self.files.shown().iter().rev().filter(|x| x.here && x.picture()).filter_map(|x| x.file.clone()).collect();
                    self.open_file_among(f, pictures);
                }
            }
            Some(Act::Folder(e)) => {
                if let Some(f) = &e.file {
                    self.hub.show_file(f);
                }
            }
            Some(Act::Chat(e)) => {
                self.sel = if e.phone { crate::app::Sel::Phone(e.device_id) } else { crate::app::Sel::Pc(e.device_id) };
            }
            Some(Act::Accept(id)) => {
                self.hub.accept_file(&id);
                self.files.refresh_soon();
            }
            Some(Act::Decline(id)) => {
                self.hub.decline_file(&id);
                self.files.refresh_soon();
            }
            None => {}
        }
    }

    /// Everyone, then each device with its number of files. Centered.
    fn device_chips(&mut self, ui: &mut Ui, p: &Palette, phones: &[Device], peers: &[Peer]) {
        let count = |id: &str| self.files.list.iter().filter(|e| e.device_id == id && e.state == State::Done).count();
        let mut chips: Vec<Chip> = vec![(None, None, "Everyone".into(), None)];
        for ph in phones {
            chips.push((Some(ph.id.clone()), Some(Icon::Phone), ph.name.clone(), Some(count(&ph.id))));
        }
        for pc in peers {
            chips.push((Some(pc.id.clone()), Some(Icon::Pc), pc.name.clone(), Some(count(&pc.id))));
        }
        let widths: Vec<f32> = chips.iter().map(|(_, i, t, n)| chip_width(ui, i.is_some(), t, *n)).collect();
        let total = widths.iter().sum::<f32>() + 8.0 * (widths.len().saturating_sub(1)) as f32;
        let avail = ui.available_width();
        let mut picked = None;
        let mut draw = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for ((id, icon, text, n), w) in chips.iter().zip(&widths) {
                let selected = &self.files.device == id;
                if chip(ui, p, *w, *icon, text, *n, selected).clicked() {
                    picked = Some(id.clone());
                }
            }
        };
        if total <= avail {
            ui.horizontal(|ui| {
                ui.add_space((avail - total) / 2.0);
                draw(ui);
            });
        } else {
            ui.horizontal_wrapped(|ui| draw(ui));
        }
        if let Some(id) = picked {
            self.files.device = id;
        }
    }

    /// All / Received / Sent on the left, the search field on the right.
    fn filter_row(&mut self, ui: &mut Ui, p: &Palette) {
        ui.horizontal(|ui| {
            let labels = [(DirFilter::All, "All"), (DirFilter::Received, "Received"), (DirFilter::Sent, "Sent")];
            let font = FontId::proportional(13.0);
            let widths: Vec<f32> = labels.iter().map(|(_, t)| ui.painter().layout_no_wrap(t.to_string(), font.clone(), p.label).size().x + 24.0).collect();
            let (outer, _) = ui.allocate_exact_size(vec2(widths.iter().sum::<f32>() + 4.0, 30.0), Sense::hover());
            ui.painter().rect_filled(outer, CornerRadius::same(15), p.field);
            let mut x = outer.min.x + 2.0;
            for ((value, text), w) in labels.iter().zip(&widths) {
                let r = Rect::from_min_size(pos2(x, outer.min.y + 2.0), vec2(*w, 26.0));
                let resp = ui.interact(r, theme::id(("files", ("dir", *text))), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                let on = self.files.dir == *value;
                if on {
                    ui.painter().rect_filled(r, CornerRadius::same(13), p.label);
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, CornerRadius::same(13), p.field_hover);
                }
                ui.painter().text(r.center(), Align2::CENTER_CENTER, *text, font.clone(), if on { p.bg } else { p.label });
                if resp.clicked() {
                    self.files.dir = *value;
                }
                x += w;
            }
            widgets::trailing(ui, |ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.files.search)
                        .hint_text("Search file names")
                        .margin(Margin { left: 30, right: 8, top: 7, bottom: 7 })
                        .desired_width(200.0),
                );
                icons::draw(ui.painter(), Icon::Search, field.rect.left_center() + vec2(16.0, 0.0), 14.0, p.label2);
            });
        });
    }

    /// One row of tiles, or all of them when opened. The last tile opens or closes the rest.
    fn media_grid(&mut self, ui: &mut Ui, p: &Palette, media: &[&Entry], h24: bool) -> Option<Act> {
        let w = ui.available_width();
        let cols = (((w + TILE_GAP) / (130.0 + TILE_GAP)).floor() as usize).clamp(3, 8);
        let tile_w = (w - TILE_GAP * (cols - 1) as f32) / cols as f32;
        let tile_h = (tile_w * 0.95).clamp(96.0, 170.0);
        let open = self.files.media_open;
        let (shown, extra): (Vec<&Entry>, Option<String>) = if open {
            (media.to_vec(), (media.len() > cols).then(|| "Show less".to_string()))
        } else if media.len() > cols {
            (media[..cols - 1].to_vec(), Some(format!("+ {} more", media.len() - (cols - 1))))
        } else {
            (media.to_vec(), None)
        };
        let n = shown.len() + usize::from(extra.is_some());
        let rows = n.div_ceil(cols);
        let (area, _) = ui.allocate_exact_size(vec2(w, rows as f32 * tile_h + (rows.saturating_sub(1)) as f32 * TILE_GAP), Sense::hover());
        let at = |i: usize| {
            let (r, c) = (i / cols, i % cols);
            Rect::from_min_size(pos2(area.min.x + c as f32 * (tile_w + TILE_GAP), area.min.y + r as f32 * (tile_h + TILE_GAP)), vec2(tile_w, tile_h))
        };
        let today = Local::now().date_naive();
        let mut act = None;
        for (i, e) in shown.iter().enumerate() {
            if let Some(a) = tile(ui, p, at(i), e, today, h24) {
                act = Some(a);
            }
        }
        if let Some(label) = extra {
            let r = at(shown.len());
            let resp = ui.interact(r, theme::id(("files", "media_more")), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            ui.painter().rect_filled(r, CornerRadius::same(10), if resp.hovered() { p.field_hover } else { p.field });
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.0), p.label2);
            if resp.clicked() {
                self.files.media_open = !open;
            }
        }
        act
    }
}

fn chip_width(ui: &Ui, icon: bool, text: &str, count: Option<usize>) -> f32 {
    let font = FontId::proportional(13.0);
    let mut w = 24.0 + ui.painter().layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE).size().x;
    if icon {
        w += 20.0;
    }
    if let Some(n) = count {
        w += 6.0 + ui.painter().layout_no_wrap(n.to_string(), font, Color32::WHITE).size().x;
    }
    w
}

fn chip(ui: &mut Ui, p: &Palette, w: f32, icon: Option<Icon>, text: &str, count: Option<usize>, selected: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if selected {
        p.tint
    } else if resp.hovered() {
        p.field_hover
    } else {
        p.field
    };
    let (fg, fg2) = if selected { (p.on_tint, p.on_tint.gamma_multiply(0.8)) } else { (p.label, p.label2) };
    ui.painter().rect_filled(r, CornerRadius::same(15), fill);
    let mut x = r.min.x + 12.0;
    if let Some(icon) = icon {
        icons::draw(ui.painter(), icon, pos2(x + 7.0, r.center().y), 14.0, fg);
        x += 20.0;
    }
    let font = FontId::proportional(13.0);
    let g = ui.painter().layout_no_wrap(text.to_string(), font.clone(), fg);
    let gw = g.size().x;
    ui.painter().galley(pos2(x, r.center().y - g.size().y / 2.0), g, fg);
    if let Some(n) = count {
        ui.painter().text(pos2(x + gw + 6.0, r.center().y), Align2::LEFT_CENTER, n.to_string(), font, fg2);
    }
    resp
}

/// "14:02" today, "Yesterday", "Fri" in the last week, else "3 Dec".
fn short_when(ts: f64, today: NaiveDate, h24: bool) -> String {
    let Some(t) = clock::local(ts) else { return String::new() };
    let day = t.date_naive();
    match (today - day).num_days() {
        0 => clock::time_text(&t, h24),
        1 => "Yesterday".into(),
        2..=6 => day.format("%a").to_string(),
        _ if day.year() == today.year() => day.format("%-d %b").to_string(),
        _ => day.format("%-d %b %Y").to_string(),
    }
}

fn arrow(incoming: bool, p: &Palette) -> (Icon, Color32) {
    if incoming {
        (Icon::ArrowDown, p.green)
    } else {
        (Icon::ArrowUp, p.tint_text)
    }
}

/// A picture drawn to fill `r`, cut to its shape.
fn cover(ui: &Ui, r: Rect, pic: &crate::pictures::Pic, radius: u8) {
    let a = pic.aspect;
    let (rw, rh) = (r.width() / a.x.max(1.0), r.height() / a.y.max(1.0));
    let uv = if rw > rh {
        let h = rh / rw;
        Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
    } else {
        let w = rw / rh;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
    };
    egui::Image::new(egui::load::SizedTexture::new(pic.id, r.size())).uv(uv).corner_radius(CornerRadius::same(radius)).paint_at(ui, r);
}

fn tile(ui: &mut Ui, p: &Palette, r: Rect, e: &Entry, today: NaiveDate, h24: bool) -> Option<Act> {
    let visible = ui.is_rect_visible(r);
    let resp = ui.interact(r, theme::id(("files", ("tile", &e.key))), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !visible {
        return None;
    }
    let painter = ui.painter_at(r);
    let radius = CornerRadius::same(10);
    let pic = if e.picture() { crate::pictures::show(ui.ctx(), &e.key, e.path(), e.thumb.as_deref(), visible) } else { None };
    let offered = matches!(e.state, State::Offered(_));
    let not_here = e.state == State::Done && !e.here;
    match &pic {
        Some(pic) => cover(ui, r, pic, 10),
        None => {
            painter.rect_filled(r, radius, p.field);
            if !offered && !not_here {
                let icon = if e.picture() { Icon::Picture } else { Icon::Video };
                icons::draw(&painter, icon, r.center() - vec2(0.0, 10.0), 28.0, p.label2);
            }
        }
    }
    if offered || not_here {
        painter.rect_filled(r, radius, Color32::from_black_alpha(110));
        let c = r.center() - vec2(0.0, 10.0);
        if offered {
            icons::draw(&painter, Icon::Download, c - vec2(0.0, 10.0), 22.0, Color32::WHITE);
            painter.text(c + vec2(0.0, 14.0), Align2::CENTER_CENTER, format!("Get  |  {}", size(e.size)), FontId::proportional(12.0), Color32::WHITE);
        } else {
            painter.text(c, Align2::CENTER_CENTER, "Not on this PC", FontId::proportional(12.0), Color32::WHITE);
        }
    } else if resp.hovered() {
        painter.rect_filled(r, radius, Color32::from_white_alpha(18));
    }
    if pic.is_none() && !offered && !not_here && is_video_name(&e.name) {
        // a play mark on videos (no picture of them is made)
        let c = r.center() - vec2(0.0, 10.0);
        painter.circle_filled(c, 20.0, Color32::from_black_alpha(90));
    }
    // caption: who and when
    let strip = Rect::from_min_max(pos2(r.min.x, r.max.y - 24.0), r.max);
    painter.rect_filled(strip, CornerRadius { nw: 0, ne: 0, sw: 10, se: 10 }, Color32::from_black_alpha(150));
    let (icon, _) = arrow(e.incoming, p);
    let text = format!("{} {}  |  {}", if e.incoming { "From" } else { "To" }, e.device, short_when(e.ts, today, h24));
    icons::draw(&painter, icon, pos2(strip.min.x + 14.0, strip.center().y), 12.0, if e.incoming { Color32::from_rgb(0x4C, 0xD2, 0x7A) } else { Color32::from_rgb(0x4D, 0xA3, 0xFF) });
    let g = widgets::one_line(&painter, &text, 11.0, Color32::WHITE, strip.width() - 30.0);
    painter.galley(pos2(strip.min.x + 24.0, strip.center().y - g.size().y / 2.0), g, Color32::WHITE);
    let tip = format!("{}  ({})", e.name, size(e.size));
    let resp = resp.on_hover_text(tip);
    if !resp.clicked() {
        return None;
    }
    match &e.state {
        State::Offered(id) => Some(Act::Accept(id.clone())),
        State::Done if e.here => Some(Act::Open(e.clone())),
        _ => None,
    }
}

/// The list: a header, then the files by day, newest first.
fn table(ui: &mut Ui, p: &Palette, list: &[Entry], h24: bool) -> Option<Act> {
    let mut act = None;
    egui::Frame::new().fill(p.card).corner_radius(CornerRadius::same(theme::CARD_RADIUS)).inner_margin(Margin::same(6)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let w = ui.available_width();
        let cols = Cols::new(w);
        // header
        let (r, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
        let font = FontId::proportional(11.0);
        let y = r.center().y;
        let painter = ui.painter();
        painter.text(pos2(r.min.x + cols.name, y), Align2::LEFT_CENTER, "NAME", font.clone(), p.label2);
        painter.text(pos2(r.min.x + cols.who, y), Align2::LEFT_CENTER, "FROM / TO", font.clone(), p.label2);
        painter.text(pos2(r.min.x + cols.size_end, y), Align2::RIGHT_CENTER, "SIZE", font.clone(), p.label2);
        painter.text(pos2(r.min.x + cols.time_end, y), Align2::RIGHT_CENTER, "TIME", font, p.label2);

        let today = Local::now().date_naive();
        let mut day: Option<NaiveDate> = None;
        for e in list {
            let d = clock::local(e.ts).map(|t| t.date_naive());
            if d != day || day.is_none() {
                day = d;
                let (r, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
                let label = d.map(|d| clock::day_label(d, today)).unwrap_or_default().to_uppercase();
                ui.painter().text(pos2(r.min.x + 12.0, r.max.y - 8.0), Align2::LEFT_BOTTOM, label, FontId::proportional(11.0), p.label2);
            }
            if let Some(a) = row(ui, p, &cols, w, e, h24) {
                act = Some(a);
            }
        }
    });
    act
}

/// Where the columns start (from the left edge of a row).
struct Cols {
    thumb: f32,
    name: f32,
    name_w: f32,
    who: f32,
    who_w: f32,
    size_end: f32,
    time_end: f32,
}

impl Cols {
    fn new(w: f32) -> Cols {
        let pad = 12.0;
        let time_w = 70.0;
        let size_w = 80.0;
        let thumb = pad;
        let name = thumb + 32.0 + GAP;
        let time_end = w - pad;
        let size_end = time_end - time_w - GAP;
        // a narrow window takes the room from "from / to" first, so the name keeps at least 80 points
        let room = size_end - size_w - GAP - (name + 80.0 + GAP);
        let who_w = (w * 0.26).clamp(140.0, 250.0).min(room).max(90.0);
        let who = size_end - size_w - GAP - who_w;
        Cols { thumb, name, name_w: (who - GAP - name).max(40.0), who, who_w, size_end, time_end }
    }
}

/// A capsule button inside a row.
fn small_button(ui: &mut Ui, p: &Palette, at: egui::Pos2, text: &str, id: egui::Id, primary: bool) -> (Response, f32) {
    let font = FontId::proportional(12.0);
    let g = ui.painter().layout_no_wrap(text.to_string(), font, p.label);
    let w = g.size().x + 20.0;
    let r = Rect::from_min_size(pos2(at.x - w, at.y - 13.0), vec2(w, 26.0));
    let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let (fill, fg) = if primary {
        (if resp.hovered() { p.tint.gamma_multiply(0.88) } else { p.tint }, p.on_tint)
    } else {
        (if resp.hovered() { p.outline.gamma_multiply(0.6) } else { p.field_hover }, p.label)
    };
    ui.painter().rect_filled(r, CornerRadius::same(13), fill);
    ui.painter().galley(pos2(r.min.x + 10.0, r.center().y - g.size().y / 2.0), g, fg);
    (resp, w)
}

fn row(ui: &mut Ui, p: &Palette, cols: &Cols, w: f32, e: &Entry, h24: bool) -> Option<Act> {
    let (r, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click());
    if !ui.is_rect_visible(r) {
        return None;
    }
    let hovered = ui.rect_contains_pointer(r);
    let painter = ui.painter().clone();
    if hovered {
        painter.rect_filled(r, CornerRadius::same(theme::FIELD_RADIUS), p.field);
    }
    let y = r.center().y;
    let x0 = r.min.x;
    let dim = matches!(e.state, State::Declined(_) | State::Info(_));

    // the small picture or the kind of file
    let t = Rect::from_center_size(pos2(x0 + cols.thumb + 16.0, y), Vec2::splat(32.0));
    let pic = if e.picture() { crate::pictures::show(ui.ctx(), &e.key, e.path(), e.thumb.as_deref(), true) } else { None };
    match &pic {
        Some(pic) => cover(ui, t, pic, 6),
        None => {
            painter.rect_filled(t, CornerRadius::same(6), if hovered { p.field_hover } else { p.field });
            let icon = if e.picture() {
                Icon::Picture
            } else if is_video_name(&e.name) {
                Icon::Video
            } else {
                Icon::File
            };
            icons::draw(&painter, icon, t.center(), 16.0, p.label2);
        }
    }

    // actions take the end of the name column while the pointer is on the row
    let mut act = None;
    let mut name_w = cols.name_w;
    if hovered && e.state == State::Done {
        let mut x = x0 + cols.name + cols.name_w;
        let mut buttons = vec![("Chat", 2u8)];
        if e.here {
            buttons.push(("Folder", 1));
            buttons.push(("Open", 0));
        }
        for (text, k) in buttons {
            let (b, bw) = small_button(ui, p, pos2(x, y), text, theme::id(("files", ("row", &e.key, k))), false);
            x -= bw + 6.0;
            if b.clicked() {
                act = Some(match k {
                    0 => Act::Open(e.clone()),
                    1 => Act::Folder(e.clone()),
                    _ => Act::Chat(e.clone()),
                });
            }
        }
        name_w = (x - (x0 + cols.name) - 4.0).max(30.0);
    }
    let g = widgets::one_line(&painter, &e.name, 13.0, if dim { p.label2 } else { p.label }, name_w);
    painter.galley(pos2(x0 + cols.name, y - g.size().y / 2.0), g, p.label);

    // from or to
    let (icon, color) = arrow(e.incoming, p);
    icons::draw(&painter, icon, pos2(x0 + cols.who + 8.0, y), 15.0, color);
    let who = if e.incoming { format!("From {}", e.device) } else { format!("Sent to {}", e.device) };
    let g = widgets::one_line(&painter, &who, 13.0, p.label, cols.who_w - 22.0);
    painter.galley(pos2(x0 + cols.who + 22.0, y - g.size().y / 2.0), g, p.label);

    // size and time, or what happened to the file
    let end = x0 + cols.time_end;
    match &e.state {
        State::Done => {
            painter.text(pos2(x0 + cols.size_end, y), Align2::RIGHT_CENTER, size(e.size), FontId::proportional(13.0), p.label2);
            let time = clock::local(e.ts).map(|t| clock::time_text(&t, h24)).unwrap_or_default();
            painter.text(pos2(end, y), Align2::RIGHT_CENTER, time, FontId::proportional(13.0), p.label2);
        }
        State::Declined(why) => {
            let g = painter.layout_no_wrap("Declined".into(), FontId::proportional(12.0), p.red);
            let gw = g.size().x;
            painter.galley(pos2(end - gw, y - g.size().y / 2.0), g, p.red);
            icons::draw(&painter, Icon::Blocked, pos2(end - gw - 12.0, y), 14.0, p.red);
            if let Some(why) = why {
                let area = Rect::from_min_max(pos2(end - gw - 22.0, r.min.y), pos2(end, r.max.y));
                ui.interact(area, theme::id(("files", ("why", &e.key))), Sense::hover()).on_hover_text(why);
            }
        }
        State::Offered(id) => {
            let (dec, dw) = small_button(ui, p, pos2(end, y), "Decline", theme::id(("files", ("dec", id))), false);
            let (get, _) = small_button(ui, p, pos2(end - dw - 6.0, y), "Get", theme::id(("files", ("get", id))), true);
            if get.clicked() {
                act = Some(Act::Accept(id.clone()));
            }
            if dec.clicked() {
                act = Some(Act::Decline(id.clone()));
            }
        }
        State::Progress(done) => {
            let bar = Rect::from_min_max(pos2(x0 + cols.size_end - 80.0, y - 2.0), pos2(x0 + cols.size_end, y + 2.0));
            painter.rect_filled(bar, CornerRadius::same(2), p.field_hover);
            painter.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * done.clamp(0.0, 1.0), bar.height())), CornerRadius::same(2), p.tint);
            painter.text(pos2(end, y), Align2::RIGHT_CENTER, format!("{} %", (done * 100.0).round() as u32), FontId::proportional(13.0), p.label2);
        }
        State::Info(text) => {
            painter.text(pos2(end, y), Align2::RIGHT_CENTER, text, FontId::proportional(12.0), p.label2);
        }
    }

    if act.is_none() && resp.double_clicked() && e.here {
        act = Some(Act::Open(e.clone()));
    }
    if e.state == State::Done {
        resp.context_menu(|ui| {
            if e.here && ui.button("Open").clicked() {
                act = Some(Act::Open(e.clone()));
                ui.close();
            }
            if e.here && ui.button("Show in folder").clicked() {
                act = Some(Act::Folder(e.clone()));
                ui.close();
            }
            if ui.button("Go to chat").clicked() {
                act = Some(Act::Chat(e.clone()));
                ui.close();
            }
        });
    }
    act
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        assert!(is_media("IMG_1.JPG"));
        assert!(is_media("clip.mov"));
        assert!(is_video_name("a.Mp4"));
        assert!(!is_media("notes.md"));
        assert!(!is_media("archive.mp4.zip"));
    }

    #[test]
    fn columns_fit() {
        for w in [420.0, 700.0, 1200.0] {
            let c = Cols::new(w);
            assert!(c.name + c.name_w <= c.who - GAP + 0.5, "name runs into who at {w}");
            assert!(c.who + c.who_w <= c.size_end - 80.0 - GAP + 0.5);
            assert!(c.time_end <= w);
        }
    }
}
