//! Grid view (G): multi-selection, favourites, sort & filter, and moving photos to the Trash.

use super::{contain, name, tool, App, FILTER_H, GOLD, TITLE_H};
use crate::loader::{Info, Job};
use crate::ui::{dropdown, glass, plural, semibold, BLUE, DIM, GLASS, TRASH};
use egui::{pos2, vec2, Align2, Color32, FontId, Id, Key, Modifiers, Pos2, Rect, Sense, Stroke, Ui};
use egui_phosphor::regular as ph;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

const HEAD_H: f32 = 34.0;

#[derive(Clone, Copy, PartialEq, Default, Debug, serde::Serialize, serde::Deserialize)]
pub(super) enum SortBy {
    #[default]
    Name,
    Time,
    Size,
}

impl SortBy {
    const ALL: [SortBy; 3] = [SortBy::Name, SortBy::Time, SortBy::Size];

    fn label(self) -> &'static str {
        match self {
            SortBy::Name => "Name",
            SortBy::Time => "Capture time",
            SortBy::Size => "File size",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Default, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Sort {
    pub(super) by: SortBy,
    pub(super) desc: bool,
}

const KINDS: [&str; 4] = ["IIQ", "ARW", "JPG", "Other"];

fn kind(p: &Path) -> usize {
    match p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
        Some("iiq") => 0,
        Some("arw") => 1,
        Some("jpg" | "jpeg") => 2,
        _ => 3,
    }
}

/// What the grid shows of the folder (the Annotate filter applies first).
#[derive(Clone, Default, PartialEq, Debug)]
pub(super) struct Filter {
    /// The Favourites tab.
    favs: bool,
    /// Name contains (case-insensitive).
    text: String,
    /// Days "YYYY:MM:DD", inclusive; from == to is one day.
    from: Option<String>,
    to: Option<String>,
    /// File types switched off (`KINDS` order).
    hide: [bool; 4],
}

impl Filter {
    /// Type or date narrowing (the Filter button lights up).
    fn narrowing(&self) -> bool {
        self.from.is_some() || self.to.is_some() || self.hide.contains(&true)
    }

    fn keep(&self, p: &Path, info: Option<&Info>, fav: bool) -> bool {
        if self.favs && !fav || self.hide[kind(p)] {
            return false;
        }
        if !self.text.is_empty() && !name(p).to_lowercase().contains(&self.text.to_lowercase()) {
            return false;
        }
        if self.from.is_some() || self.to.is_some() {
            // not read yet: unknown day, hidden until it is
            let Some(day) = info.and_then(|i| i.time.get(..10)) else { return false };
            if self.from.as_deref().is_some_and(|f| day < f) || self.to.as_deref().is_some_and(|t| day > t) {
                return false;
            }
        }
        true
    }
}

/// Sort `order` (indices into `files`, ascending = name order, as `list_dir` sorts) by `s`; ties keep name order.
fn sort(order: &mut [usize], files: &[PathBuf], infos: Option<&HashMap<PathBuf, Info>>, s: Sort) {
    let info = |i: usize| infos.and_then(|m| m.get(&files[i]));
    match s.by {
        SortBy::Name => order.sort_unstable(),
        SortBy::Time => order.sort_by(|&a, &b| info(a).map(|x| &x.time).cmp(&info(b).map(|x| &x.time)).then(a.cmp(&b))),
        SortBy::Size => order.sort_by_key(|&i| (info(i).map(|x| x.size), i)),
    }
    if s.desc {
        order.reverse();
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Click {
    /// Plain click: just this one.
    One,
    /// Cmd / Ctrl: add or remove it.
    Toggle,
    /// Shift: everything between the anchor (last plain / Cmd click) and it, in grid order.
    Range,
}

fn click(sel: &mut HashSet<PathBuf>, anchor: &mut Option<PathBuf>, order: &[&PathBuf], hit: &Path, how: Click) {
    match how {
        Click::One => {
            sel.clear();
            sel.insert(hit.to_path_buf());
            *anchor = Some(hit.to_path_buf());
        }
        Click::Toggle => {
            if !sel.remove(hit) {
                sel.insert(hit.to_path_buf());
            }
            *anchor = Some(hit.to_path_buf());
        }
        Click::Range => {
            let pos = |p: &Path| order.iter().position(|q| q.as_path() == p);
            let Some(b) = pos(hit) else { return };
            let a = match anchor.as_deref().and_then(pos) {
                Some(a) => a,
                None => {
                    *anchor = Some(hit.to_path_buf());
                    b
                }
            };
            sel.clear();
            sel.extend(order[a.min(b)..=a.max(b)].iter().map(|p| (*p).clone()));
        }
    }
}

/// Starred photos by absolute path, in `favourites.json` under the user folder (never next to the photos).
pub(super) struct Favs {
    set: BTreeSet<PathBuf>,
    file: PathBuf,
}

impl Favs {
    pub(super) fn load(file: PathBuf) -> Self {
        let set = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Favs { set, file }
    }

    pub(super) fn has(&self, p: &Path) -> bool {
        self.set.contains(p)
    }

    /// Star (`on`) or unstar `paths`, saved at once (tmp + rename: a crash never leaves half a file).
    fn set(&mut self, paths: &[PathBuf], on: bool) -> Result<(), String> {
        for p in paths {
            if on {
                self.set.insert(p.clone());
            } else {
                self.set.remove(p);
            }
        }
        let dir = self.file.parent().ok_or("no folder")?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_vec_pretty(&self.set).map_err(|e| e.to_string())?;
        let tmp = self.file.with_extension("tmp");
        std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &self.file)).map_err(|e| e.to_string())
    }
}

/// Moving to the Trash, one job per file: how many asked, still out, failures ("name: error").
struct Trashing {
    total: usize,
    left: usize,
    failed: Vec<String>,
}

pub(super) struct Grid {
    pub(super) sel: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    pub(super) sort: Sort,
    filter: Filter,
    /// Capture time + size of the open folder's files (`Job::Info`); None while being read.
    infos: Option<HashMap<PathBuf, Info>>,
    pub(super) favs: Favs,
    trashing: Option<Trashing>,
    /// The search box had focus last frame (egui drops it on Esc before `keys` sees the Esc).
    typing: bool,
}

impl Grid {
    pub(super) fn new(sort: Sort) -> Self {
        let favs = Favs::load(iiq::user_dir(false).join("favourites.json"));
        Grid { sel: HashSet::new(), anchor: None, sort, filter: Filter::default(), infos: None, favs, trashing: None, typing: false }
    }
}

impl App {
    /// A folder was listed: a new one drops the selection and its days; its infos are (re)read in the background.
    pub(super) fn grid_listed(&mut self, dir: &Path, new: bool) {
        if new {
            self.g.sel.clear();
            self.g.anchor = None;
            self.g.infos = None;
            (self.g.filter.from, self.g.filter.to) = (None, None);
        }
        self.loader.push(Job::Info(dir.to_path_buf(), self.files.clone()), false);
    }

    pub(super) fn grid_infos(&mut self, dir: PathBuf, v: Vec<(PathBuf, Info)>) {
        if self.dir.as_ref() == Some(&dir) {
            self.g.infos = Some(v.into_iter().collect());
        }
    }

    /// Indices the grid shows, in its order: the Annotate filter, then the grid's filter and sort.
    // ponytail: recomputed every frame (O(n log n)); cache by (files, filter, sort) if folders of 10k+ stutter
    pub(super) fn grid_list(&self) -> Vec<usize> {
        let infos = self.g.infos.as_ref();
        let mut v: Vec<usize> = self.visible().into_iter().filter(|&i| {
            let p = &self.files[i];
            self.g.filter.keep(p, infos.and_then(|m| m.get(p)), self.g.favs.has(p))
        }).collect();
        sort(&mut v, &self.files, infos, self.g.sort);
        v
    }

    /// Make `i` current and the only one selected (arrows, Home / End in the grid).
    fn grid_go(&mut self, i: usize) {
        self.go(i);
        if let Some(p) = self.current().cloned() {
            self.g.sel = HashSet::from([p.clone()]);
            self.g.anchor = Some(p);
        }
    }

    /// Arrows in the grid: `d` cells through the grid's order.
    pub(super) fn grid_step(&mut self, d: isize) {
        let order = self.grid_list();
        let Some(last) = order.len().checked_sub(1) else { return };
        let k = match order.iter().position(|&i| i == self.idx) {
            Some(k) => (k as isize + d).clamp(0, last as isize) as usize,
            None => 0,
        };
        self.grid_go(order[k]);
    }

    pub(super) fn grid_ends(&mut self, home: bool) {
        let order = self.grid_list();
        if let Some(&i) = if home { order.first() } else { order.last() } {
            self.grid_go(i);
        }
    }

    /// What S stars and Delete trashes in the grid: the selection, in grid order.
    fn targets(&self) -> Vec<PathBuf> {
        self.grid_list().into_iter().map(|i| self.files[i].clone()).filter(|p| self.g.sel.contains(p)).collect()
    }

    /// Grid keys, before the viewer's: ⌘A, Delete / ⌫, S, Esc (clears a selection).
    pub(super) fn grid_keys(&mut self, ctx: &egui::Context) {
        let k = |m: Modifiers, key: Key| ctx.input_mut(|i| i.consume_key(m, key));
        if std::mem::take(&mut self.g.typing) && k(Modifiers::NONE, Key::Escape) {
            return; // Esc left the search box: stay in the grid
        }
        if k(Modifiers::COMMAND, Key::A) {
            self.g.sel = self.grid_list().into_iter().map(|i| self.files[i].clone()).collect();
        }
        if k(Modifiers::NONE, Key::Backspace) || k(Modifiers::NONE, Key::Delete) || k(Modifiers::COMMAND, Key::Backspace) || k(Modifiers::COMMAND, Key::Delete) {
            self.ask_trash(self.targets());
        }
        if k(Modifiers::NONE, Key::S) {
            self.star(self.targets());
        }
        if !self.g.sel.is_empty() && k(Modifiers::NONE, Key::Escape) {
            self.g.sel.clear();
        }
    }

    /// Star `paths`, or unstar them when all are starred already.
    pub(super) fn star(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            self.toast("Select photos to star (click, ⌘-click, ⇧-click)");
            return;
        }
        let on = !paths.iter().all(|p| self.g.favs.has(p));
        if let Err(e) = self.g.favs.set(&paths, on) {
            self.toast(format!("Could not save favourites: {e}"));
        }
    }

    pub(super) fn ask_trash(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            self.toast(format!("Select photos to move to the {TRASH}"));
        } else {
            self.confirm_trash = Some(paths);
        }
    }

    /// "Move N photos to the Trash?" — never a permanent delete.
    pub(super) fn trash_modal(&mut self, ctx: &egui::Context) {
        let Some(paths) = self.confirm_trash.clone() else { return };
        let (mut yes, mut no) = (false, false);
        egui::Modal::new(Id::unique("trash")).frame(glass(14).inner_margin(20)).show(ctx, |ui| {
            ui.set_width(320.0);
            let title = match paths.as_slice() {
                [p] => format!("Move “{}” to the {TRASH}?", name(p)),
                _ => format!("Move {} to the {TRASH}?", plural(paths.len(), "photo")),
            };
            ui.label(egui::RichText::new(title).font(semibold(14.0)));
            let it = if paths.len() == 1 { "it" } else { "them" };
            let from = if cfg!(windows) { "the Recycle Bin" } else { "the Trash in Finder" };
            ui.label(egui::RichText::new(format!("You can restore {it} from {from}.")).size(12.0).color(Color32::from_gray(160)));
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                yes = ui.add(egui::Button::new(egui::RichText::new(format!("Move to {TRASH}")).color(Color32::WHITE)).fill(BLUE).corner_radius(6)).clicked() || ui.input(|i| i.key_pressed(Key::Enter));
                no = ui.add(egui::Button::new("Cancel").corner_radius(6)).clicked() || ui.input(|i| i.key_pressed(Key::Escape));
            });
        });
        if yes {
            let n = paths.len();
            let t = self.g.trashing.get_or_insert(Trashing { total: 0, left: 0, failed: Vec::new() });
            t.total += n;
            t.left += n;
            for p in paths {
                self.loader.push(Job::Trash(p), true);
            }
        }
        if yes || no {
            self.confirm_trash = None;
        }
    }

    /// One file's `Job::Trash` came back (already dropped from `files` if it moved); the toast once all are back.
    pub(super) fn trashed(&mut self, p: &Path, r: Result<(), String>) {
        self.g.sel.remove(p);
        let Some(t) = self.g.trashing.as_mut() else { return };
        if let Err(e) = r {
            t.failed.push(format!("{}: {e}", name(p)));
        }
        t.left = t.left.saturating_sub(1);
        if t.left > 0 {
            return;
        }
        let Some(t) = self.g.trashing.take() else { return };
        let moved = t.total - t.failed.len();
        let msg = match (t.failed.first(), t.total) {
            (None, 1) => format!("Moved {} to the {TRASH}", name(p)),
            (None, n) => format!("Moved {} to the {TRASH}", plural(n, "photo")),
            (Some(f), n) => {
                let more = if t.failed.len() > 1 { format!(" (+{} more)", t.failed.len() - 1) } else { String::new() };
                format!("Moved {moved} of {n} to the {TRASH}. Could not move {f}{more}")
            }
        };
        self.toast(msg);
    }

    pub(super) fn grid_view(&mut self, ui: &mut Ui, full: Rect) {
        let mut area = Rect::from_min_max(pos2(full.left(), full.top() + TITLE_H + 8.0), full.max);
        if self.filtering() {
            let band = Rect::from_min_size(area.min, vec2(area.width(), FILTER_H));
            self.filter_bar(ui, band);
            area.min.y = band.bottom() + 4.0;
        }
        let order = self.grid_list();
        let head = Rect::from_min_size(area.min, vec2(area.width(), HEAD_H));
        self.grid_header(ui, head, order.len());
        area.min.y = head.bottom() + 4.0;
        if order.is_empty() {
            let t = if self.g.filter.favs && self.g.filter == (Filter { favs: true, ..Filter::default() }) { "No favourites here yet: select photos and press S" } else { "No photos match" };
            ui.painter().text(area.center() - vec2(0.0, 40.0), Align2::CENTER_CENTER, t, FontId::proportional(13.0), DIM);
            return;
        }
        let (cw, ch) = (196.0, 172.0);
        let cols = ((area.width() - 24.0) / cw).floor().max(1.0) as usize;
        self.grid_cols = cols;
        let rows = order.len().div_ceil(cols);
        let x_pad = (area.width() - cols as f32 * cw) / 2.0;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let scroll_to = std::mem::take(&mut self.grid_scroll).then_some(self.idx);
        let mods = ui.input(|i| i.modifiers);
        let (mut clicked, mut opened, mut starred) = (None, None, None);
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(&mut child, ch, rows, |ui, range| {
            for row in range {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ch), Sense::hover());
                for col in 0..cols {
                    let Some(&i) = order.get(row * cols + col) else { break };
                    let p = self.files[i].clone();
                    let cell = Rect::from_min_size(pos2(r.left() + x_pad + col as f32 * cw, r.top()), vec2(cw, ch)).shrink(6.0);
                    let resp = ui.interact(cell, Id::unique(("grid", i)), Sense::click());
                    let (cur, sel, fav) = (i == self.idx, self.g.sel.contains(&p), self.g.favs.has(&p));
                    if cur || sel || resp.hovered() {
                        ui.painter().rect_filled(cell, 8.0, Color32::from_white_alpha(if cur || sel { 22 } else { 10 }));
                    }
                    let img_box = Rect::from_min_max(cell.min + vec2(8.0, 8.0), pos2(cell.right() - 8.0, cell.bottom() - 26.0));
                    let fit = match self.thumb(&p) {
                        Some(t) => {
                            let fit = contain(t.resolution_vec2(), img_box);
                            ui.painter().image(t.id(), fit, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
                            self.badge(ui, fit, i);
                            fit
                        }
                        None => {
                            ui.painter().rect_filled(img_box.shrink(10.0), 4.0, Color32::from_gray(28));
                            img_box.shrink(10.0)
                        }
                    };
                    if sel {
                        ui.painter().rect_stroke(fit.expand(2.0), 3.0, Stroke::new(2.0, BLUE), egui::StrokeKind::Outside);
                        let c = fit.left_top() + vec2(12.0, 12.0);
                        ui.painter().circle(c, 8.5, BLUE, Stroke::new(1.5, Color32::WHITE));
                        ui.painter().text(c, Align2::CENTER_CENTER, ph::CHECK_FAT, FontId::proportional(10.0), Color32::WHITE);
                    }
                    // the star: always when starred, on hover / selected to star it
                    let star = Rect::from_center_size(fit.left_bottom() + vec2(14.0, -14.0), vec2(22.0, 22.0));
                    let sresp = ui.interact(star, Id::unique(("star", i)), Sense::click()).on_hover_text(if fav { "Unstar (S)" } else { "Star (S)" });
                    if fav || sel || resp.hovered() || sresp.hovered() {
                        ui.painter().circle_filled(star.center(), 11.0, GLASS);
                        star_icon(ui.painter(), star.center(), 7.5, fav, sresp.hovered());
                    }
                    ui.painter().text(pos2(cell.center().x, cell.bottom() - 13.0), Align2::CENTER_CENTER, name(&p), FontId::proportional(11.5), if cur || sel { Color32::WHITE } else { Color32::from_gray(170) });
                    if scroll_to == Some(i) {
                        ui.scroll_to_rect(cell, None);
                    }
                    if sresp.clicked() {
                        starred = Some(p.clone());
                    } else if resp.clicked() {
                        clicked = Some((i, p.clone()));
                    }
                    if resp.double_clicked() {
                        opened = Some(i);
                    }
                }
            }
        });
        if let Some(p) = starred {
            self.star(vec![p]);
        }
        if let Some((i, p)) = clicked {
            let how = if mods.shift { Click::Range } else if mods.command { Click::Toggle } else { Click::One };
            let paths: Vec<&PathBuf> = order.iter().map(|&j| &self.files[j]).collect();
            click(&mut self.g.sel, &mut self.g.anchor, &paths, &p, how);
            self.go(i);
        }
        if let Some(i) = opened {
            self.go(i);
            self.grid = false;
        }
    }

    /// All | Favourites, search, Filter, Sort on the left; the selection's actions on the right.
    fn grid_header(&mut self, ui: &mut Ui, band: Rect, shown: usize) {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(band.shrink2(vec2(18.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let ui = &mut child;
        ui.spacing_mut().item_spacing.x = 6.0;
        let nfav = self.files.iter().filter(|p| self.g.favs.has(p)).count();
        let f = &mut self.g.filter;
        for (fav, t) in [(false, "All".to_string()), (true, format!("{}  Favourites ({nfav})", ph::STAR))] {
            if ui.add(egui::Button::selectable(f.favs == fav, egui::RichText::new(t).size(11.5)).frame_when_inactive(true).corner_radius(6)).clicked() {
                f.favs = fav;
            }
        }
        ui.add_space(8.0);
        let search = ui.add(egui::TextEdit::singleline(&mut f.text).hint_text(format!("{}  Search names", ph::MAGNIFYING_GLASS)).desired_width(150.0));
        self.g.typing = search.has_focus();
        let narrowing = f.narrowing();
        let fb = ui.add(egui::Button::selectable(narrowing, egui::RichText::new(format!("{}  Filter", ph::FUNNEL)).size(11.5)).frame_when_inactive(true).corner_radius(6));
        let (files, infos) = (&self.files, self.g.infos.as_ref());
        egui::Popup::menu(&fb).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_min_width(220.0);
            ui.label(egui::RichText::new("Type").font(semibold(11.5)).color(DIM));
            let mut counts = [0usize; 4];
            for p in files {
                counts[kind(p)] += 1;
            }
            ui.horizontal(|ui| {
                for (k, n) in counts.into_iter().enumerate().filter(|&(k, n)| n > 0 || k < 3) {
                    let mut on = !f.hide[k];
                    if ui.checkbox(&mut on, format!("{} ({n})", KINDS[k])).changed() {
                        f.hide[k] = !on;
                    }
                }
            });
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Date").font(semibold(11.5)).color(DIM));
            let Some(infos) = infos else {
                ui.label(egui::RichText::new(format!("{}  Reading capture dates…", ph::SPINNER_GAP)).size(11.5).color(DIM));
                return;
            };
            let mut days: BTreeMap<&str, usize> = BTreeMap::new();
            for i in infos.values() {
                if let Some(d) = i.time.get(..10) {
                    *days.entry(d).or_default() += 1;
                }
            }
            let show = |d: &str| d.replace(':', "-");
            if ui.selectable_label(f.from.is_none() && f.to.is_none(), "Any date").clicked() {
                (f.from, f.to) = (None, None);
            }
            for (&d, n) in &days {
                let one = f.from.as_deref() == Some(d) && f.to.as_deref() == Some(d);
                if ui.selectable_label(one, format!("{}  ({n})", show(d))).clicked() {
                    (f.from, f.to) = (Some(d.to_string()), Some(d.to_string()));
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                for (label, v) in [("From", &mut f.from), ("to", &mut f.to)] {
                    ui.label(egui::RichText::new(label).size(11.5));
                    egui::ComboBox::from_id_salt(("grid_day", label)).width(96.0).selected_text(v.as_deref().map_or("Any".into(), show)).show_ui(ui, |ui| {
                        if ui.selectable_label(v.is_none(), "Any").clicked() {
                            *v = None;
                        }
                        for &d in days.keys() {
                            if ui.selectable_label(v.as_deref() == Some(d), show(d)).clicked() {
                                *v = Some(d.to_string());
                            }
                        }
                    });
                }
            });
            if f.narrowing() {
                ui.add_space(6.0);
                if ui.button("Reset filter").clicked() {
                    (f.from, f.to, f.hide) = (None, None, [false; 4]);
                }
            }
        });
        ui.add_space(8.0);
        let s = &mut self.g.sort;
        let sb = dropdown(ui, 150.0, &format!("Sort: {}", s.by.label()));
        egui::Popup::menu(&sb).show(|ui| {
            for by in SortBy::ALL {
                if ui.selectable_label(s.by == by, by.label()).clicked() {
                    s.by = by;
                }
            }
        });
        let (icon, tip) = if s.desc { (ph::SORT_DESCENDING, "Descending (click: ascending)") } else { (ph::SORT_ASCENDING, "Ascending (click: descending)") };
        if tool(ui, icon, false, tip).clicked() {
            s.desc = !s.desc;
        }
        if s.by == SortBy::Time && self.g.infos.is_none() {
            ui.label(egui::RichText::new(format!("{}  Reading dates…", ph::SPINNER_GAP)).size(11.5).color(DIM));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let n = self.g.sel.len();
            let trash = tool(ui, ph::TRASH, false, &format!("Move to {TRASH} (Delete)"));
            let all_fav = n > 0 && self.g.sel.iter().all(|p| self.g.favs.has(p));
            let star = tool(ui, ph::STAR, all_fav, if all_fav { "Unstar (S)" } else { "Star (S)" });
            let all = tool(ui, ph::SELECTION_ALL, false, "Select all (⌘A)");
            if n > 0 && tool(ui, ph::X, false, "Deselect (Esc)").clicked() {
                self.g.sel.clear();
            }
            let t = if n > 0 { format!("{n} selected") } else { plural(shown, "photo") };
            ui.label(egui::RichText::new(t).font(semibold(12.0)).color(if n > 0 { Color32::WHITE } else { DIM }));
            if trash.clicked() {
                self.ask_trash(self.targets());
            }
            if star.clicked() {
                self.star(self.targets());
            }
            if all.clicked() {
                self.g.sel = self.grid_list().into_iter().map(|i| self.files[i].clone()).collect();
            }
        });
    }
}

/// Phosphor's outline star, or a filled gold one (the fill font isn't loaded): a fan over the star's 10 corners.
pub(super) fn star_icon(p: &egui::Painter, c: Pos2, r: f32, filled: bool, hot: bool) {
    if !filled {
        p.text(c, Align2::CENTER_CENTER, ph::STAR, FontId::proportional(r * 2.1), Color32::from_gray(if hot { 255 } else { 215 }));
        return;
    }
    let col = if hot { GOLD.gamma_multiply(1.2) } else { GOLD };
    let mut m = egui::Mesh::default();
    m.colored_vertex(c, col);
    for k in 0..10 {
        let a = (-90.0 + 36.0 * k as f32).to_radians();
        let rr = if k % 2 == 0 { r } else { r * 0.45 };
        m.colored_vertex(c + vec2(a.cos(), a.sin()) * rr, col);
    }
    for k in 0..10u32 {
        m.add_triangle(0, 1 + k, 1 + (k + 1) % 10);
    }
    p.add(m);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|n| PathBuf::from(format!("/f/{n}"))).collect()
    }

    #[test]
    fn selection_clicks() {
        let files = paths(&["a", "b", "c", "d", "e"]);
        let order: Vec<&PathBuf> = files.iter().collect();
        let (mut sel, mut anchor) = (HashSet::new(), None);
        let has = |sel: &HashSet<PathBuf>, n: &[&str]| sel.len() == n.len() && paths(n).iter().all(|p| sel.contains(p));
        click(&mut sel, &mut anchor, &order, &files[1], Click::One);
        assert!(has(&sel, &["b"]));
        click(&mut sel, &mut anchor, &order, &files[3], Click::Range);
        assert!(has(&sel, &["b", "c", "d"]));
        click(&mut sel, &mut anchor, &order, &files[0], Click::Range); // same anchor, other side: replaces
        assert!(has(&sel, &["a", "b"]));
        click(&mut sel, &mut anchor, &order, &files[4], Click::Toggle);
        assert!(has(&sel, &["a", "b", "e"]));
        click(&mut sel, &mut anchor, &order, &files[0], Click::Toggle);
        assert!(has(&sel, &["b", "e"]));
        click(&mut sel, &mut anchor, &order, &files[2], Click::Range); // anchor: the last ⌘-click (a)
        assert!(has(&sel, &["a", "b", "c"]));
        // anchor filtered out of the order: the range is just the hit, which becomes the anchor
        click(&mut sel, &mut anchor, &order[1..3], &files[1], Click::Range);
        assert!(has(&sel, &["b"]));
        assert_eq!(anchor.as_deref(), Some(files[1].as_path()));
        click(&mut sel, &mut anchor, &order, &files[2], Click::One);
        assert!(has(&sel, &["c"]));
    }

    #[test]
    fn sort_keys() {
        let files = paths(&["a.iiq", "b.iiq", "c.iiq", "d.iiq"]);
        let infos: HashMap<PathBuf, Info> = [("2026:11:27 10:00:02", 30), ("2026:11:27 10:00:01", 10), ("2026:11:26 09:00:00", 20)]
            .into_iter()
            .zip(&files)
            .map(|((t, s), p)| (p.clone(), Info { time: t.into(), size: s }))
            .collect(); // d: not read yet
        let run = |by, desc| {
            let mut v = vec![0, 1, 2, 3];
            sort(&mut v, &files, Some(&infos), Sort { by, desc });
            v
        };
        assert_eq!(run(SortBy::Name, false), [0, 1, 2, 3]);
        assert_eq!(run(SortBy::Name, true), [3, 2, 1, 0]);
        assert_eq!(run(SortBy::Time, false), [3, 2, 1, 0]); // unknown first, then oldest
        assert_eq!(run(SortBy::Time, true), [0, 1, 2, 3]);
        assert_eq!(run(SortBy::Size, false), [3, 1, 2, 0]);
        let mut v = vec![2, 0, 1];
        sort(&mut v, &files, None, Sort { by: SortBy::Size, desc: false }); // nothing read: name order
        assert_eq!(v, [0, 1, 2]);
    }

    #[test]
    fn filter_predicate() {
        let info = |t: &str| Info { time: t.into(), size: 1 };
        let (p, jpg) = (Path::new("/f/P0044274.IIQ"), Path::new("/f/LR_00003.JPG"));
        let day = info("2026:11:27 10:00:00");
        let mut f = Filter::default();
        assert!(f.keep(p, None, false));
        f.favs = true;
        assert!(!f.keep(p, None, false) && f.keep(p, None, true));
        f = Filter { text: "4274".into(), ..Filter::default() };
        assert!(f.keep(p, None, false) && !f.keep(jpg, None, false));
        f.text = "lr_".into(); // case-insensitive
        assert!(f.keep(jpg, None, false));
        f = Filter { hide: [false, false, true, false], ..Filter::default() };
        assert!(f.keep(p, None, false) && !f.keep(jpg, None, false));
        assert!(f.narrowing());
        f = Filter { from: Some("2026:11:27".into()), to: Some("2026:11:27".into()), ..Filter::default() };
        assert!(f.keep(p, Some(&day), false));
        assert!(!f.keep(p, Some(&info("2026:11:28 00:00:00")), false));
        assert!(!f.keep(p, None, false)); // date unknown yet
        f.to = None;
        assert!(f.keep(p, Some(&info("2027:01:01 00:00:00")), false));
        assert!(!f.keep(p, Some(&info("2026:11:26 23:59:59")), false));
    }

    #[test]
    fn favourites_round_trip() {
        let dir = std::env::temp_dir().join(format!("rawsight-favs-{}", std::process::id()));
        let file = dir.join("favourites.json");
        let mut f = Favs::load(file.clone());
        assert!(!f.has(Path::new("/f/a.IIQ")));
        let ps = paths(&["a.IIQ", "b.IIQ", "c.IIQ"]);
        f.set(&ps, true).unwrap();
        f.set(&ps[1..2], false).unwrap();
        let g = Favs::load(file.clone());
        assert!(g.has(&ps[0]) && !g.has(&ps[1]) && g.has(&ps[2]));
        std::fs::write(&file, b"not json").unwrap(); // unreadable: starts empty, never panics
        assert!(!Favs::load(file).has(&ps[0]));
        let _ = std::fs::remove_dir_all(dir);
    }
}
