//! GIFs: moving GIFs in the chat, and your own collection of GIFs to send with two clicks.
//!
//! The collection is a folder (`gifs` in Bridge's data folder). Every GIF you send or receive is copied into it,
//! and you can add your own. Nothing comes from the internet. A GIF is kept once, however often it is used; the one
//! used last is shown first.
//!
//! Moving GIFs are decoded on a background thread into small frames (at most [`EDGE`] pixels), kept as textures for
//! a while, and the frame for the current time is drawn.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use bridge_core::thumb;
use egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions, Vec2};

/// Longest side of a GIF frame, in pixels: enough for a bubble on a sharp screen.
const EDGE: u32 = 480;
/// More frames are not shown (a GIF this long starts over after them).
const MAX_FRAMES: usize = 240;
/// Moving GIFs kept decoded at the same time; the ones not drawn for longest are dropped first.
const KEEP: usize = 48;

// ------------------------------------------------------------------------------------------------ the collection

/// The folder of the collection.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("gifs")
}

/// The GIFs of the collection, the one used last first. Each is kept in a folder of its own (named after its
/// content), under its own name, so it is sent under that name.
pub fn list(data_dir: &Path) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(folder(data_dir)) else { return Vec::new() };
    let mut out: Vec<(SystemTime, PathBuf)> = dir
        .flatten()
        .filter_map(|e| gif_in(&e.path()))
        .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH), p))
        .collect();
    out.sort_by_key(|e| std::cmp::Reverse(e.0));
    out.into_iter().map(|(_, p)| p).collect()
}

/// The GIF in one folder of the collection.
fn gif_in(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(thumb::is_gif_name))
}

/// Put a GIF into the collection (a copy), or mark it as used just now when it is there already. Other files
/// are left alone. Returns the file in the collection.
pub fn keep(data_dir: &Path, file: &Path) -> Option<PathBuf> {
    let name = file.file_name()?.to_str()?;
    if !thumb::is_gif_name(name) {
        return None;
    }
    let bytes = std::fs::read(file).ok()?;
    if bytes.len() > 64 * 1024 * 1024 || !bytes.starts_with(b"GIF8") {
        return None;
    }
    // the same GIF under another name is the same GIF
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    let dir = folder(data_dir).join(format!("{:016x}", h.finish()));
    if let Some(existing) = gif_in(&dir) {
        touch(&existing);
        return Some(existing);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let target = dir.join(name);
    std::fs::write(&target, &bytes).ok()?;
    Some(target)
}

/// Take a GIF out of the collection.
pub fn remove(file: &Path) {
    match file.parent() {
        Some(dir) if dir.parent().and_then(|d| d.file_name()).is_some_and(|n| n == "gifs") => {
            let _ = std::fs::remove_dir_all(dir);
        }
        _ => {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// Mark a GIF of the collection as used now (it moves to the front).
pub fn touch(file: &Path) {
    if let Ok(f) = std::fs::File::options().append(true).open(file) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// The name to show for a GIF of the collection.
pub fn label(file: &Path) -> String {
    file.file_stem().and_then(|n| n.to_str()).unwrap_or("").to_string()
}

// ------------------------------------------------------------------------------------------------ playing them

struct Anim {
    frames: Vec<(TextureHandle, u32)>,
    total_ms: u64,
    size: Vec2,
    used: u64,
}

type Decoded = Arc<Mutex<Vec<(String, Option<Vec<thumb::Frame>>)>>>;

#[derive(Default)]
struct Cache {
    anims: HashMap<String, Anim>,
    failed: HashSet<String>,
    requested: HashSet<String>,
    decoded: Decoded,
    jobs: Option<Sender<(String, PathBuf)>>,
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Cache>>);

fn shared(ctx: &Context) -> Shared {
    ctx.data_mut(|d| d.get_temp_mut_or_insert_with(crate::theme::id("bridge-gifs"), Shared::default).clone())
}

fn lock(c: &Mutex<Cache>) -> std::sync::MutexGuard<'_, Cache> {
    c.lock().unwrap_or_else(|e| e.into_inner())
}

/// What to draw now for a moving GIF.
pub struct Now {
    pub id: TextureId,
    /// Width and height in pixels.
    pub size: Vec2,
}

/// The frame of the GIF at `path` to draw now, `None` while it is being decoded (or when it cannot be).
/// `key` names the file (the same file, the same key). Asks for the next frame to be drawn in time.
pub fn frame(ctx: &Context, key: &str, path: &Path, visible: bool) -> Option<Now> {
    let shared = shared(ctx);
    let mut c = lock(&shared.0);
    let pass = ctx.cumulative_pass_nr();
    collect(&mut c, ctx, pass);
    if let Some(a) = c.anims.get_mut(key) {
        a.used = pass;
        if a.frames.len() == 1 || a.total_ms == 0 {
            return Some(Now { id: a.frames[0].0.id(), size: a.size });
        }
        let now_ms = (ctx.input(|i| i.time) * 1000.0) as u64;
        let mut t = now_ms % a.total_ms;
        for (tex, delay) in &a.frames {
            if t < *delay as u64 {
                if visible {
                    ctx.request_repaint_after(Duration::from_millis(*delay as u64 - t));
                }
                return Some(Now { id: tex.id(), size: a.size });
            }
            t -= *delay as u64;
        }
        return Some(Now { id: a.frames[0].0.id(), size: a.size });
    }
    if visible && !c.failed.contains(key) && !c.requested.contains(key) {
        if c.jobs.is_none() {
            start(&mut c, ctx);
        }
        c.requested.insert(key.to_string());
        if let Some(tx) = &c.jobs {
            let _ = tx.send((key.to_string(), path.to_path_buf()));
        }
    }
    None
}

/// Could not be read as a GIF (then it is drawn as an ordinary picture).
pub fn failed(ctx: &Context, key: &str) -> bool {
    lock(&shared(ctx).0).failed.contains(key)
}

fn start(c: &mut Cache, ctx: &Context) {
    let (tx, rx) = channel::<(String, PathBuf)>();
    let decoded = c.decoded.clone();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("bridge-gifs".into())
        .spawn(move || {
            while let Ok((key, path)) = rx.recv() {
                let frames = thumb::decode_gif(&path, EDGE, MAX_FRAMES);
                decoded.lock().unwrap_or_else(|e| e.into_inner()).push((key, frames));
                ctx.request_repaint();
            }
        })
        .ok();
    c.jobs = Some(tx);
}

fn collect(c: &mut Cache, ctx: &Context, pass: u64) {
    let done: Vec<_> = std::mem::take(&mut *c.decoded.lock().unwrap_or_else(|e| e.into_inner()));
    for (key, frames) in done {
        c.requested.remove(&key);
        let Some(frames) = frames else {
            c.failed.insert(key);
            continue;
        };
        let size = Vec2::new(frames[0].picture.width as f32, frames[0].picture.height as f32);
        let mut total = 0u64;
        let textures = frames
            .into_iter()
            .enumerate()
            .map(|(i, f)| {
                total += f.delay_ms as u64;
                let img = ColorImage::from_rgba_unmultiplied([f.picture.width as usize, f.picture.height as usize], &f.picture.pixels);
                (ctx.load_texture(format!("gif:{key}:{i}"), img, TextureOptions::LINEAR), f.delay_ms)
            })
            .collect();
        c.anims.insert(key, Anim { frames: textures, total_ms: total, size, used: pass });
    }
    if c.anims.len() > KEEP {
        let mut by_age: Vec<(u64, String)> = c.anims.iter().map(|(k, a)| (a.used, k.clone())).collect();
        by_age.sort();
        for (_, k) in by_age.into_iter().take(c.anims.len() - KEEP) {
            c.anims.remove(&k);
        }
    }
}

/// A key for a file of the collection (its path).
pub fn key_for(path: &Path) -> String {
    format!("c:{}", path.display())
}

// ------------------------------------------------------------------------------------------------ the picker

/// The panel of your GIFs above the text box. A click sends one.
pub struct Panel {
    pub search: String,
    list: Vec<PathBuf>,
    read: Option<std::time::Instant>,
    opened: bool,
}

/// What the user did in the panel.
#[derive(Default)]
pub struct PanelOut {
    pub send: Option<PathBuf>,
    pub close: bool,
    pub add: bool,
    pub folder: bool,
    pub remove: Option<PathBuf>,
}

impl Panel {
    pub fn new() -> Panel {
        Panel { search: String::new(), list: Vec::new(), read: None, opened: false }
    }

    /// Read the folder again soon (after adding or removing).
    pub fn refresh(&mut self) {
        self.read = None;
    }

    /// Draw the panel with its bottom left corner at `bottom_left`, `width` wide.
    pub fn show(&mut self, ctx: &Context, data_dir: &Path, bottom_left: egui::Pos2, width: f32) -> PanelOut {
        use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Rect, Sense};
        if self.read.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.list = list(data_dir);
            self.read = Some(std::time::Instant::now());
        }
        let mut out = PanelOut::default();
        // the click that opened the panel must not close it again
        let first = !self.opened;
        let height = 320.0;
        let p = crate::theme::palette_of(ctx);
        let area = egui::Area::new(crate::theme::id("gif_panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(bottom_left - vec2(0.0, height))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(egui::Stroke::new(1.0, p.outline))
                    .corner_radius(CornerRadius::same(crate::theme::CARD_RADIUS))
                    .shadow(egui::Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_black_alpha(70) })
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(width - 20.0);
                        ui.set_height(height - 20.0);
                        ui.horizontal(|ui| {
                            let field = ui.add(
                                egui::TextEdit::singleline(&mut self.search)
                                    .hint_text("Search your GIFs")
                                    .margin(egui::Margin { left: 30, right: 8, top: 6, bottom: 6 })
                                    .desired_width((width - 250.0).max(120.0)),
                            );
                            if !self.opened {
                                field.request_focus();
                                self.opened = true;
                            }
                            crate::icons::draw(ui.painter(), crate::icons::Icon::Search, field.rect.left_center() + vec2(16.0, 0.0), 14.0, p.label2);
                            crate::widgets::trailing(ui, |ui| {
                                if crate::widgets::plain(ui, "Close").clicked() {
                                    out.close = true;
                                }
                                if crate::widgets::plain(ui, "Folder").on_hover_text("Open the folder of your GIFs").clicked() {
                                    out.folder = true;
                                }
                                if crate::widgets::plain(ui, "Add GIFs\u{2026}").on_hover_text("Add GIF files to your collection").clicked() {
                                    out.add = true;
                                }
                            });
                        });
                        ui.add_space(6.0);
                        let needle = self.search.trim().to_lowercase();
                        let shown: Vec<&PathBuf> = self.list.iter().filter(|f| needle.is_empty() || label(f).to_lowercase().contains(&needle)).collect();
                        if shown.is_empty() {
                            ui.add_space(30.0);
                            ui.vertical_centered(|ui| {
                                let text = if self.list.is_empty() {
                                    "No GIFs yet. Every GIF you send or receive is kept here,\nand you can add your own with \u{201c}Add GIFs\u{2026}\u{201d}."
                                } else {
                                    "No GIF with that name."
                                };
                                crate::widgets::footnote(ui, text);
                            });
                            return;
                        }
                        egui::ScrollArea::vertical().id_salt("gif_grid").auto_shrink([false, false]).show(ui, |ui| {
                            let w = ui.available_width();
                            let gap = 6.0;
                            let cols = ((w + gap) / (110.0 + gap)).floor().max(2.0) as usize;
                            let tile = (w - gap * (cols - 1) as f32) / cols as f32;
                            let rows = shown.len().div_ceil(cols);
                            let (grid, _) = ui.allocate_exact_size(vec2(w, rows as f32 * (tile + gap) - gap), Sense::hover());
                            for (i, file) in shown.iter().enumerate() {
                                let r = Rect::from_min_size(
                                    pos2(grid.min.x + (i % cols) as f32 * (tile + gap), grid.min.y + (i / cols) as f32 * (tile + gap)),
                                    vec2(tile, tile),
                                );
                                let visible = ui.is_rect_visible(r);
                                let resp = ui.interact(r, crate::theme::id(("gif_tile", file.as_path())), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                                if !visible {
                                    continue;
                                }
                                ui.painter().rect_filled(r, CornerRadius::same(8), p.field);
                                match frame(ctx, &key_for(file), file, true) {
                                    Some(now) => {
                                        // the middle of the GIF, filling the square
                                        let (a, b) = (now.size.x.max(1.0), now.size.y.max(1.0));
                                        let uv = if a > b {
                                            let k = b / a;
                                            Rect::from_min_max(pos2((1.0 - k) / 2.0, 0.0), pos2((1.0 + k) / 2.0, 1.0))
                                        } else {
                                            let k = a / b;
                                            Rect::from_min_max(pos2(0.0, (1.0 - k) / 2.0), pos2(1.0, (1.0 + k) / 2.0))
                                        };
                                        egui::Image::new(egui::load::SizedTexture::new(now.id, r.size())).uv(uv).corner_radius(CornerRadius::same(8)).paint_at(ui, r);
                                    }
                                    None if failed(ctx, &key_for(file)) => {
                                        ui.painter().text(r.center(), Align2::CENTER_CENTER, "?", FontId::proportional(20.0), p.label2);
                                    }
                                    None => {}
                                }
                                if resp.hovered() {
                                    ui.painter().rect_stroke(r, CornerRadius::same(8), egui::Stroke::new(2.0, p.tint), egui::StrokeKind::Inside);
                                }
                                let resp = resp.on_hover_text(format!("{}  (click to send)", label(file)));
                                if resp.clicked() {
                                    out.send = Some((*file).clone());
                                }
                                resp.context_menu(|ui| {
                                    if ui.button("Remove from your GIFs").clicked() {
                                        out.remove = Some((*file).clone());
                                        ui.close();
                                    }
                                });
                            }
                        });
                    });
            });
        // Esc, or a click somewhere else, closes it
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) || (!first && area.response.clicked_elsewhere() && !egui::Popup::is_any_open(ctx)) {
            out.close = true;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny one-frame GIF (written by hand; only the beginning "GIF8" is checked here).
    fn gif(path: &Path, shade: u8) {
        let data: Vec<u8> = vec![
            b'G', b'I', b'F', b'8', b'9', b'a', 1, 0, 1, 0, 0x80, 0, 0, shade, shade, shade, 0, 0, 0, 0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0, 0x3B,
        ];
        std::fs::write(path, data).unwrap();
    }

    #[test]
    fn the_collection_keeps_each_gif_once() {
        let data = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let a = src.path().join("Cat jump!.gif");
        let b = src.path().join("other name.GIF");
        gif(&a, 10);
        std::fs::copy(&a, &b).unwrap();
        let c = src.path().join("dog.gif");
        gif(&c, 200);
        let kept = keep(data.path(), &a).unwrap();
        assert_eq!(label(&kept), "Cat jump!");
        assert_eq!(kept.file_name().unwrap(), "Cat jump!.gif", "sent under its own name");
        assert_eq!(keep(data.path(), &b).unwrap(), kept, "same content, same file");
        keep(data.path(), &c).unwrap();
        assert_eq!(list(data.path()).len(), 2);
        assert!(keep(data.path(), &src.path().join("x.png")).is_none());
        let not_gif = src.path().join("fake.gif");
        std::fs::write(&not_gif, b"hello").unwrap();
        assert!(keep(data.path(), &not_gif).is_none());
        remove(&kept);
        assert_eq!(list(data.path()).len(), 1);
    }
}
