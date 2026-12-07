//! The note / label popover: class chips, text, colour.

use super::*;

impl Notes {
    pub(super) fn popover(&mut self, ctx: &egui::Context) {
        let Some(e) = &mut self.edit else { return };
        let (id, focus) = (e.id, std::mem::take(&mut e.focus));
        let Some(anchor) = self.hits.iter().find(|h| h.0 == id).map(|(_, h, _)| match h {
            Hit::Pin(tip) => *tip + vec2(16.0, 0.0),
            Hit::Poly(pts) => pts.iter().fold(pos2(f32::NEG_INFINITY, f32::INFINITY), |a, p| pos2(a.x.max(p.x), a.y.min(p.y))) + vec2(10.0, 0.0),
        }) else {
            return;
        };
        let Some(i) = self.list.iter().position(|n| n.id == id) else { return };
        let mut n = self.list[i].clone();
        let (mut changed, mut close, mut delete) = (false, false, false);
        let mut class = None;
        let set = self.set.clone();
        let suggested = match &n.status {
            Status::Suggested { model, score } => Some((*score, model.clone())),
            _ => None,
        };
        // left of the notes panel, below the toolbar, above the status bar
        let mut room = ctx.content_rect();
        room.max.x = self.panel_left.map_or(room.max.x, |x| x - 8.0);
        room.min.y += 92.0;
        room.max.y -= 28.0;
        let iw = POPOVER_W - 2.0 * PAD;
        egui::Area::new(Id::unique(("note_edit", id))).fixed_pos(anchor).order(egui::Order::Foreground).constrain_to(room).show(ctx, |ui| {
            // opaque: the bottom bar and photo read as noise through 85 % glass
            glass(14).fill(Color32::from_rgb(30, 30, 30)).inner_margin(egui::Margin { left: PAD as i8, right: PAD as i8, top: 0, bottom: PAD as i8 }).show(ui, |ui| {
                ui.set_width(iw);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // header: kind icon, title, score, delete
                let (r, _) = ui.allocate_exact_size(vec2(iw, 42.0), Sense::hover());
                let icon = if suggested.is_some() { ph::SPARKLE } else if n.kind == Kind::Pin { ph::MAP_PIN } else { ph::BOUNDING_BOX };
                ui.painter().text(pos2(r.left() + 7.0, r.center().y), Align2::CENTER_CENTER, icon, FontId::proportional(15.0), c32(n.color));
                let class_name = n.class.as_deref().and_then(|c| set.as_ref()?.class(c)).map(|c| c.name.clone());
                let title = if suggested.is_some() { "Suggestion".to_string() } else { class_name.unwrap_or_else(|| "Note".into()) };
                let t = ui.painter().text(pos2(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, title, semibold(13.0), Color32::WHITE);
                if let Some((score, model)) = &suggested {
                    let g = ui.painter().layout_no_wrap(format!("{:.0}%", score * 100.0), FontId::proportional(11.0), Color32::from_gray(210));
                    let b = Rect::from_min_size(pos2(t.right() + 8.0, r.center().y - 9.0), vec2(g.size().x + 14.0, 18.0));
                    ui.painter().rect_filled(b, 9.0, Color32::from_white_alpha(22));
                    ui.painter().galley(b.center() - g.size() / 2.0, g, Color32::WHITE);
                    ui.interact(b, Id::unique("note_score"), Sense::hover()).on_hover_text(format!("Confidence · model {model}"));
                }
                let del = if cfg!(target_os = "macos") { "Delete (⌫)" } else { "Delete (Del)" };
                if icon_button(ui, Rect::from_center_size(pos2(r.right() - 10.0, r.center().y), vec2(24.0, 24.0)), ph::TRASH, del).clicked() {
                    delete = true;
                }
                // Esc while typing (otherwise the canvas has it): close, the note stays
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    close = true;
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                    close = true;
                }

                // class chips (boxes, when the project has classes): the classes, then "Note"
                if let Some(s) = set.as_ref().filter(|s| n.kind == Kind::Rect && !s.classes.is_empty()) {
                    caption(ui, "Class");
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                        for c in &s.classes {
                            if chip(ui, c, n.class.as_deref() == Some(c.id.as_str())).clicked() {
                                class = Some(Some(c.id.clone()));
                            }
                        }
                        let plain = notes::Class { id: String::new(), name: "Note".into(), color: self.color, key: None };
                        if chip(ui, &plain, n.class.is_none()).on_hover_text("Plain note: not used for training").clicked() {
                            class = Some(None);
                        }
                    });
                }

                // text
                caption(ui, if n.kind == Kind::Pin { "Note" } else { "Note (optional)" });
                let te = egui::Frame::new()
                    .fill(Color32::from_black_alpha(60))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| ui.add(egui::TextEdit::multiline(&mut n.text).frame(egui::Frame::NONE).hint_text("Add a note…").desired_rows(if n.kind == Kind::Pin { 3 } else { 2 }).desired_width(f32::INFINITY)))
                    .inner;
                if focus {
                    te.request_focus();
                }
                changed |= te.changed();

                // colour: a classed note takes its class colour
                if n.class.is_none() {
                    caption(ui, "Colour");
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (name, c) in notes::PALETTE {
                            if swatch(ui, c, n.color == c).on_hover_text(name).clicked() {
                                n.color = c;
                                changed = true;
                            }
                        }
                        let mut c = c32(n.color);
                        if egui::color_picker::color_edit_button_srgba(ui, &mut c, egui::color_picker::Alpha::Opaque).on_hover_text("Custom colour").changed() {
                            n.color = c.to_array();
                            changed = true;
                        }
                    });
                }

                // footer: OK (a suggestion is reviewed with the keys or its on-image ✓ ✕)
                ui.add_space(12.0);
                let (r, _) = ui.allocate_exact_size(vec2(iw, 26.0), Sense::hover());
                if suggested.is_none() && pill(ui, Rect::from_min_max(pos2(r.right() - 70.0, r.top()), r.max), "OK", BLUE, true, 12.0).on_hover_text(if cfg!(target_os = "macos") { "⌘↩" } else { "Ctrl+Enter" }).clicked() {
                    close = true;
                }
            });
        });
        if delete {
            self.delete(id);
            return;
        }
        if let Some(c) = class {
            n.color = c.as_deref().and_then(|c| set.as_ref()?.class(c)).map_or(self.color, |c| c.color);
            self.choose(c.clone());
            n.class = c;
            changed = true;
        } else if changed && n.color != self.list[i].color {
            self.color = n.color;
            self.persist(ctx);
        }
        if changed {
            n.modified = notes::now();
            self.list[i] = n;
            self.save();
        }
        if close {
            self.close_edit();
        }
    }
}

/// Small grey caption above a popover group.
fn caption(ui: &mut Ui, t: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    ui.painter().text(pos2(r.left(), r.bottom() - 7.0), Align2::LEFT_CENTER, t, FontId::proportional(11.0), DIM);
}

/// Class choice in the popover: dot, name, shortcut keycap; filled with the class colour when chosen.
fn chip(ui: &mut Ui, c: &notes::Class, on: bool) -> egui::Response {
    let g = ui.painter().layout_no_wrap(c.name.clone(), FontId::proportional(11.5), Color32::WHITE);
    let w = 22.0 + g.size().x + if c.key.is_some() { 24.0 } else { 10.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 24.0), Sense::click());
    let col = c32(c.color);
    let fill = if on { col.gamma_multiply(0.38) } else { Color32::from_white_alpha(if resp.hovered() { 26 } else { 13 }) };
    ui.painter().rect(r, 12.0, fill, Stroke::new(1.0, if on { col } else { Color32::TRANSPARENT }), egui::StrokeKind::Inside);
    ui.painter().circle_filled(pos2(r.left() + 12.0, r.center().y), 4.0, col);
    ui.painter().galley(pos2(r.left() + 21.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
    if let Some(k) = c.key {
        keycap(ui.painter(), pos2(r.right() - 20.0, r.center().y), &k.to_string());
    }
    resp.on_hover_text(match c.key {
        Some(k) => format!("{} (key {k})", c.name),
        None => c.name.clone(),
    })
}
