use egui::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect};
use notes::{Kind, Note, Status};

/// Same temp HOME/APPDATA as loader.rs's test (env vars are process-wide): never the user's real notes.
fn rig(img: &'static str) -> Rig {
    // one rig at a time: they share HOME, the active project and the notes folder
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("p1v-test-{}", std::process::id()));
    std::env::set_var("HOME", &home);
    std::env::set_var("APPDATA", &home);
    let ctx = egui::Context::default();
    Rig { notes: super::Notes::new(&ctx), ctx, t: 0.0, img, tap: false, _lock: lock }
}

/// Drives `Notes::canvas` headlessly: 1000x750 image shown at 0.8 = exactly the 800x600 screen.
struct Rig {
    ctx: egui::Context,
    notes: super::Notes,
    t: f64,
    img: &'static str,
    /// `Notes::keys` said Space was tapped (last frame).
    tap: bool,
    _lock: std::sync::MutexGuard<'static, ()>,
}
impl Rig {
    fn frame(&mut self, events: Vec<Event>) {
        self.t += 0.1;
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), time: Some(self.t), events, ..Default::default() };
        let (notes, img, tap) = (&mut self.notes, self.img, &mut self.tap);
        let mut out = self.ctx.run_ui(input, |ui| {
            // as app.rs: its keys (Label mode's first) only when no text field has focus
            *tap = !ui.ctx().egui_wants_keyboard_input() && notes.keys(ui.ctx());
            let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
            let resp = ui.interact(rect, egui::Id::unique("canvas"), egui::Sense::click_and_drag());
            let view = pipeline::gpu::View { scale: 0.8, offset: egui::Vec2::ZERO, quarter_turns: 0 };
            notes.canvas(ui, &resp, rect, vec2(1000.0, 750.0), view, &Default::default(), std::path::Path::new(img));
        });
        out.textures_delta.clear();
    }
    /// One frame of `f` (a panel part) instead of the canvas.
    fn frame_ui(&mut self, events: Vec<Event>, f: impl Fn(&mut super::Notes, &mut egui::Ui)) {
        self.t += 0.1;
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), time: Some(self.t), events, ..Default::default() };
        let notes = &mut self.notes;
        let mut out = self.ctx.run_ui(input, |ui| f(notes, ui));
        out.textures_delta.clear();
    }
    fn button(&mut self, p: Pos2, pressed: bool) {
        self.frame(vec![Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
    }
    fn drag(&mut self, a: Pos2, b: Pos2) {
        self.frame(vec![Event::PointerMoved(a)]);
        self.button(a, true);
        for i in 1..=4 {
            self.frame(vec![Event::PointerMoved(a + (b - a) * i as f32 / 4.0)]);
        }
        self.button(b, false);
        self.frame(vec![]);
    }
    fn key(&mut self, key: Key) {
        self.key_mod(key, Modifiers::NONE);
    }
    fn key_mod(&mut self, key: Key, modifiers: Modifiers) {
        self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        self.frame(vec![Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers }]);
    }
}

#[test]
fn annotate_mode() {
    let mut r = rig("/nonexistent/notes-ui-label.IIQ");
    let set = notes::power_pole_template();
    let (c1, c2) = (set.classes[0].id.clone(), set.classes[1].id.clone());
    assert_eq!(set.classes[1].key, Some('2'));
    r.notes.set = Some(set);
    r.notes.label = true;
    r.frame(vec![]);

    // draw -> a box with the first class, selected, no popover; Enter deselects
    r.drag(pos2(100.0, 120.0), pos2(300.0, 240.0));
    assert_eq!(r.notes.list.len(), 1);
    assert_eq!((r.notes.list[0].kind, r.notes.list[0].pos, r.notes.list[0].class.as_ref()), (Kind::Rect, [0.125, 0.2, 0.375, 0.4], Some(&c1)));
    assert_eq!((r.notes.edit.is_none(), r.notes.sel), (true, Some(r.notes.list[0].id)));
    r.key(Key::Enter);
    assert!(r.notes.edit.is_none() && r.notes.sel.is_none());
    // so a class key now picks the class of the next box: the box just made keeps its class
    r.key(Key::Num2);
    assert_eq!((r.notes.list[0].class.as_ref(), r.notes.cur_class()), (Some(&c1), Some(c2.clone())));
    // a click without a drag: a pin note, text focused; typing goes to it; Esc closes and keeps it
    r.drag(pos2(600.0, 500.0), pos2(600.0, 500.0));
    assert_eq!((r.notes.list.len(), r.notes.list[1].kind, r.notes.list[1].class.as_ref()), (2, Kind::Pin, None));
    r.frame(vec![Event::Text("pole 12".into())]);
    assert_eq!(r.notes.list[1].text, "pole 12");
    r.key(Key::Escape);
    assert_eq!((r.notes.list.len(), r.notes.edit.is_none(), r.notes.label), (2, true, true));
    r.key_mod(Key::Z, Modifiers::COMMAND); // drawn + typed = one undo step
    assert_eq!(r.notes.list.len(), 1);

    // draw, Esc: the box stays, unselected, Annotate stays on; ⌘Z removes it
    r.drag(pos2(500.0, 300.0), pos2(600.0, 400.0));
    assert_eq!(r.notes.list.len(), 2);
    r.key(Key::Escape);
    assert_eq!((r.notes.list.len(), r.notes.edit.is_none(), r.notes.sel, r.notes.label), (2, true, None, true));
    r.key_mod(Key::Z, Modifiers::COMMAND);
    assert_eq!(r.notes.list.len(), 1);

    // draw (class 2), class key 1 while it is selected, Enter: the class is remembered; ⌘Z undoes the class, then the box
    r.drag(pos2(500.0, 300.0), pos2(600.0, 400.0));
    assert_eq!(r.notes.list[1].class.as_ref(), Some(&c2));
    r.key(Key::Num1);
    r.key(Key::Enter);
    assert_eq!(r.notes.list[1].class.as_ref(), Some(&c1));
    assert_eq!(r.notes.cur_class(), Some(c1.clone()));
    r.key_mod(Key::Z, Modifiers::COMMAND);
    assert_eq!(r.notes.list[1].class.as_ref(), Some(&c2));
    r.key_mod(Key::Z, Modifiers::COMMAND);
    assert_eq!(r.notes.list.len(), 1);
    r.key_mod(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    r.key_mod(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!((r.notes.list.len(), r.notes.list[1].class.as_ref()), (2, Some(&c1)));

    // select the first box; drag its right edge, then its body
    let id = r.notes.list[0].id;
    r.notes.sel = Some(id);
    r.frame(vec![]);
    r.drag(pos2(300.0, 180.0), pos2(340.0, 180.0));
    assert_eq!(r.notes.list[0].pos, [0.125, 0.2, 0.425, 0.4]);
    r.drag(pos2(200.0, 180.0), pos2(200.0, 210.0));
    let p = r.notes.list[0].pos;
    assert!((p[1] - 0.25).abs() < 1e-5 && (p[3] - 0.45).abs() < 1e-5 && p[0] == 0.125, "{p:?}");
    r.key_mod(Key::Z, Modifiers::COMMAND); // undo the move
    assert_eq!(r.notes.list[0].pos, [0.125, 0.2, 0.425, 0.4]);
    // class key on the selected box; Delete removes it
    r.key(Key::Num2);
    assert_eq!(r.notes.list[0].class.as_ref(), Some(&c2));
    r.key(Key::Delete);
    assert_eq!(r.notes.list.len(), 1);

    // Space: held = the canvas pans (no box), tapped = fit / 100 %
    let k = r.notes.list.len();
    let space = |pressed| Event::Key { key: Key::Space, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    r.frame(vec![space(true)]);
    assert!(!r.notes.owns_pointer());
    r.drag(pos2(100.0, 400.0), pos2(200.0, 500.0));
    assert_eq!(r.notes.list.len(), k);
    r.frame(vec![space(false)]);
    assert!(!r.tap && r.notes.owns_pointer()); // it panned: not a tap
    r.frame(vec![space(true)]);
    r.frame(vec![space(false)]);
    assert!(r.tap);

    // "Note" chosen explicitly: the next box is a plain note in the note colour, popover open for its text
    r.notes.choose(None);
    r.drag(pos2(100.0, 400.0), pos2(200.0, 500.0));
    let n = r.notes.list.last().unwrap();
    assert_eq!((n.kind, n.class.as_ref(), n.color, n.is_label()), (Kind::Rect, None, r.notes.color, false));
    assert!(r.notes.edit.as_ref().is_some_and(|e| e.id == n.id && !e.focus));
    r.key(Key::Enter);
    assert!(r.notes.edit.is_none());

    // Esc never leaves Annotate (N / ✕ do); outside it a drag draws nothing (the canvas pans)
    r.key(Key::Escape);
    assert!(r.notes.label);
    r.notes.label = false;
    r.frame(vec![]);
    assert!(!r.notes.owns_pointer());
    let k = r.notes.list.len();
    r.drag(pos2(500.0, 100.0), pos2(600.0, 200.0));
    assert_eq!(r.notes.list.len(), k);
    r.notes.list.clear();
    r.notes.save();
}

#[test]
fn place_type_move_delete() {
    let mut r = rig("/nonexistent/notes-ui-test.IIQ");
    r.notes.set = None;
    r.notes.list.clear();
    r.notes.label = true; // Annotate (N is app.rs's)
    r.drag(pos2(400.0, 300.0), pos2(400.0, 300.0)); // click -> pin
    assert_eq!(r.notes.list.len(), 1);
    assert_eq!((r.notes.list[0].kind, r.notes.list[0].pos), (notes::Kind::Pin, [0.5, 0.5, 0.5, 0.5]));
    r.frame(vec![Event::Text("crack".into())]); // popover has focus
    assert_eq!(r.notes.list[0].text, "crack");
    r.drag(pos2(100.0, 120.0), pos2(300.0, 240.0)); // drag -> rect
    assert_eq!(r.notes.list.len(), 2);
    // no project: a box is a plain note
    assert_eq!((r.notes.list[1].kind, r.notes.list[1].pos, r.notes.list[1].class.as_ref()), (notes::Kind::Rect, [0.125, 0.2, 0.375, 0.4], None));
    r.key(Key::Enter); // close the box's popover (it covers the pin)
    r.drag(pos2(400.0, 285.0), pos2(500.0, 285.0)); // grab the pin head and move it
    assert_eq!(r.notes.list[0].pos, [0.625, 0.5, 0.625, 0.5]);
    assert_eq!(r.notes.sel, Some(r.notes.list[0].id));
    r.key(Key::Backspace);
    assert_eq!(r.notes.list.len(), 1);
    r.notes.list.clear();
    r.notes.save(); // removes the test's notes file
}

#[test]
fn a_pin_nobody_wrote_on_is_not_kept() {
    let img = std::path::Path::new("/nonexistent/notes-ui-blank-pin.IIQ");
    let mut r = rig("/nonexistent/notes-ui-blank-pin.IIQ");
    (r.notes.set, r.notes.label) = (None, true);
    r.notes.list.clear();
    r.drag(pos2(400.0, 300.0), pos2(400.0, 300.0)); // click -> pin, popover open
    assert!(r.notes.list.len() == 1 && r.notes.edit.is_some());
    assert!(notes::load(img).is_empty()); // nothing written yet
    r.key(Key::Escape); // closed without a word: gone, and no undo step brings it back
    assert!(r.notes.list.is_empty() && r.notes.undo.is_empty() && notes::load(img).is_empty());
    r.drag(pos2(400.0, 300.0), pos2(400.0, 300.0));
    r.frame(vec![Event::Text("crack".into())]);
    r.key(Key::Escape);
    assert_eq!(notes::load(img).iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["crack"]); // a written note stays
    r.notes.list.clear();
    r.notes.save(); // removes the test's notes file
}

#[test]
fn invalidate_keeps_selection_and_undo() {
    // detection rewrote the open image: reload in place, keep what the user had open
    let img = "/nonexistent/notes-invalidate-test.IIQ";
    let mut r = rig(img);
    (r.notes.set, r.notes.label) = (None, true);
    r.notes.list.clear();
    r.drag(pos2(400.0, 300.0), pos2(400.0, 300.0)); // pin, popover open
    let (id, undo) = (r.notes.list[0].id, r.notes.undo.len());
    assert!(undo > 0 && r.notes.edit.is_some());
    let mut disk = notes::load(std::path::Path::new(img));
    disk.push(notes::Note { status: notes::Status::Suggested { model: "m".into(), score: 0.9 }, ..notes::Note::new(id + 1, notes::Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) });
    notes::save(std::path::Path::new(img), &disk).unwrap();
    r.notes.invalidate(std::path::Path::new(img));
    assert_eq!(r.notes.list.len(), 2);
    assert_eq!((r.notes.edit.as_ref().map(|e| e.id), r.notes.undo.len(), r.notes.saved.len()), (Some(id), undo, 2));
    r.notes.list.clear();
    r.notes.save(); // removes the test's notes file
}

#[test]
fn classes_and_suggestions() {
    let mut r = rig("/nonexistent/notes-ui-classes.IIQ");
    r.notes.set = Some(notes::LabelSet { min_score: Some(0.5), ..notes::power_pole_template() });
    r.notes.label = true;
    r.frame(vec![]); // loads (empty) notes for the test image
    let sugg = |id, score| Note { class: Some("bird-nest".into()), status: Status::Suggested { model: "m1".into(), score }, ..Note::new(id, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) };
    r.notes.list = vec![Note::new(1, Kind::Rect, [0.5, 0.5, 0.7, 0.7], [0; 4]), sugg(2, 0.9), sugg(3, 0.6), sugg(4, 0.5)];
    r.frame(vec![]);

    // class key on the selected Rect: class + class colour
    r.notes.sel = Some(1);
    r.key(Key::Num1);
    assert_eq!((r.notes.list[0].class.as_deref(), r.notes.list[0].color), (Some("broken-insulator"), notes::PALETTE[0].1));
    // drag the bottom-right corner handle (0.7, 0.7) -> screen (560, 420) to (600, 450)
    r.drag(pos2(560.0, 420.0), pos2(600.0, 450.0));
    assert_eq!(r.notes.list[0].pos, [0.5, 0.5, 0.75, 0.75]);

    r.key(Key::S); // next suggestion
    assert_eq!(r.notes.sel, Some(2));
    assert!(r.notes.jump.is_some());
    r.key(Key::Enter); // accept -> Manual, jumps on to 3
    assert_eq!(r.notes.list[1].status, Status::Manual);
    assert!(r.notes.list[1].is_label());
    assert_eq!(r.notes.sel, Some(3));
    r.key(Key::Backspace); // reject -> Rejected, kept, not drawn; on to 4
    assert_eq!((r.notes.list.len(), &r.notes.list[2].status), (4, &Status::Rejected));
    assert_eq!(r.notes.sel, Some(4));
    r.frame(vec![]);
    assert!(r.notes.hits.iter().all(|h| h.0 != 3));
    let (id, accept, _) = r.notes.actions[0]; // on-image ✓ of the selected suggestion
    assert_eq!(id, 4);
    r.drag(accept.center(), accept.center());
    assert_eq!(r.notes.list[3].status, Status::Manual);
    assert_eq!(r.notes.sel, Some(4)); // no suggestion left: stays on the accepted note...
    assert!(r.notes.jump.is_some_and(|(s, o)| s == 0.8 && o == egui::Vec2::ZERO)); // ...the view fits
    assert_eq!(r.notes.take_toast().as_deref(), Some("Reviewed · D = done"));
    r.notes.list.clear();
    r.notes.save();
}

#[test]
fn slider_everywhere_and_done_counts() {
    let mut r = rig("/nonexistent/notes-ui-slider.IIQ");
    let mut set = notes::power_pole_template();
    set.name = "rig-slider".into();
    set.min_score = Some(0.8);
    r.notes.set = Some(set);
    r.frame(vec![]);
    let sugg = |id, score| Note { class: Some("bird-nest".into()), status: Status::Suggested { model: "m1".into(), score }, ..Note::new(id, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) };
    r.notes.list = vec![sugg(1, 0.9), sugg(2, 0.75)];
    // outside Annotate the project's slider still hides the 75 % one
    r.frame(vec![]);
    assert!(!r.notes.label);
    assert_eq!(r.notes.hits.iter().map(|h| h.0).collect::<Vec<_>>(), vec![1]);
    r.notes.set.as_mut().unwrap().min_score = None; // = 70 %
    r.frame(vec![]);
    assert_eq!(r.notes.hits.len(), 2);
    r.notes.list.clear();
    r.notes.save();
}

/// One `ProjectIndex`: after each edit (re-read as app.rs does after a click / key, or as D does),
/// the panel's class counts, the Studio's Train card and the filter bar agree, and a full rescan
/// changes nothing.
#[test]
fn panel_studio_and_filter_counts_agree() {
    use crate::app::flow::{state_of, tally};
    use std::path::PathBuf;
    // three empty "images" in a folder of their own; their notes go to the temp HOME, never next to them
    let dir = std::env::temp_dir().join(format!("p1v-rig-index-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<PathBuf> = ["a", "b", "c"].iter().map(|n| dir.join(format!("{n}.IIQ"))).collect();
    for f in &files {
        std::fs::write(f, b"").unwrap();
    }
    let mut r = rig(Box::leak(files[0].to_string_lossy().into_owned().into_boxed_str()));
    let (a, c) = (files[0].clone(), files[2].clone());
    for f in &files {
        notes::save(f, &[]).unwrap();
    }
    let set = notes::LabelSet { name: "rig-index".into(), classes: notes::power_pole_template().classes, folders: vec![dir.clone()], ..Default::default() };
    notes::save_project(&set).unwrap();
    r.notes.open_project("rig-index");
    r.notes.label = true;
    let (ctx, min) = (r.ctx.clone(), r.notes.min_score());
    let mut ai = crate::ai::Studio::new(&ctx);
    // background scan of the project, as app.rs drives it every frame
    let settle = |ai: &mut crate::ai::Studio, min: f32| {
        for _ in 0..2000 {
            ai.follow(&ctx, Some("rig-index"), min, &files);
            ai.ui(&ctx, None, None, &[], 0.0);
            if !ai.train_counts().2 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the scan never finished");
    };
    let agree = |ai: &crate::ai::Studio| {
        let (studio, done, _) = ai.train_counts();
        let panel = ai.index().counts(&files);
        assert_eq!(panel, studio);
        let flow: Vec<_> = files.iter().map(|f| state_of(ai.index(), Some("rig-index"), f).expect("scanned")).collect();
        assert_eq!(flow.iter().map(|s| s.labels).sum::<usize>(), panel.iter().flat_map(|m| m.values()).sum::<usize>());
        assert_eq!(tally(flow.into_iter())[2], done);
        (panel, done)
    };
    settle(&mut ai, min);
    assert_eq!(agree(&ai), ([Default::default(), Default::default()], 0));

    // draw a box (the first class) on a: a label not done yet
    let c1 = set.classes[0].id.clone();
    r.frame(vec![]);
    r.drag(pos2(100.0, 120.0), pos2(300.0, 240.0));
    assert!(ai.update_image(&a));
    assert_eq!(agree(&ai), ([Default::default(), [(c1.clone(), 1)].into()], 0));
    // a suggestion arrives on a and is accepted (S, Enter): two labels
    let sugg = Note { class: Some(c1.clone()), status: Status::Suggested { model: "m1".into(), score: 0.9 }, ..Note::new(9, Kind::Rect, [0.6, 0.6, 0.7, 0.7], [0; 4]) };
    r.notes.list.push(sugg);
    r.notes.save();
    assert!(ai.update_image(&a));
    assert_eq!(flow_suggested(&ai, &a), 1);
    r.key(Key::S);
    r.key(Key::Enter);
    assert!(ai.update_image(&a));
    assert_eq!(flow_suggested(&ai, &a), 0);
    assert_eq!(agree(&ai), ([Default::default(), [(c1.clone(), 2)].into()], 0));
    // D on a; labels written to c by another hand, c marked done too
    notes::set_done(&a, "rig-index", true).unwrap();
    assert!(ai.update_image(&a));
    assert_eq!(agree(&ai), ([[(c1.clone(), 2)].into(), Default::default()], 1));
    notes::save(&c, &[Note { class: Some(c1.clone()), ..Note::new(1, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) }]).unwrap();
    notes::set_done(&c, "rig-index", true).unwrap();
    assert!(ai.update_image(&c));
    let now = agree(&ai);
    assert_eq!(now, ([[(c1.clone(), 3)].into(), Default::default()], 2));
    // a full rescan (a threshold change) finds the same
    settle(&mut ai, min + 0.01);
    assert_eq!(agree(&ai), now);
    for f in &files {
        let _ = notes::set_done(f, "rig-index", false);
        notes::save(f, &[]).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn flow_suggested(ai: &crate::ai::Studio, p: &std::path::Path) -> usize {
    crate::app::flow::state_of(ai.index(), ai.index().project(), p).map_or(0, |s| s.suggested)
}

#[test]
fn add_class_types_its_name_and_enter_only_commits() {
    let mut r = rig("/nonexistent/notes-ui-addclass.IIQ");
    let mut set = notes::LabelSet { name: "rig-addclass".into(), ..Default::default() };
    super::project::new_class(&mut set); // what Add class does
    (r.notes.set, r.notes.labels, r.notes.focus_class) = (Some(set), true, true);
    let ui = |n: &mut super::Notes, ui: &mut egui::Ui| n.labels_ui(ui);
    r.frame_ui(vec![], ui);
    r.frame_ui(vec![], ui);
    r.frame_ui(vec![Event::Text("Rust".into())], ui); // replaces the selected "New class"
    let enter = |pressed| Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    r.frame_ui(vec![enter(true)], ui);
    r.frame_ui(vec![enter(false)], ui);
    r.frame_ui(vec![], ui);
    r.frame_ui(vec![Event::Text("Nest".into())], ui); // the name lost focus: typed nowhere
    let names: Vec<String> = r.notes.set.as_ref().unwrap().classes.iter().map(|c| c.name.clone()).collect();
    assert_eq!(names, ["Rust"]); // Enter never leaves an empty "New class" behind
    // a name left blank gets a placeholder
    r.notes.set.as_mut().unwrap().classes[0].name.clear();
    r.notes.focus_class = true;
    r.frame_ui(vec![], ui);
    r.frame_ui(vec![], ui);
    r.frame_ui(vec![enter(true)], ui);
    r.frame_ui(vec![enter(false)], ui);
    assert_eq!(r.notes.set.as_ref().unwrap().classes[0].name, "Unnamed class");
    let _ = std::fs::remove_file(notes::project_path("rig-addclass"));
}

#[test]
fn bar_button_per_action() {
    use crate::ai::Action as A;
    let b = super::panel::bar_button;
    assert_eq!((b(&A::NewProject, false), b(&A::AddClasses, false)), (Some("New project…"), Some("Add classes")));
    assert_eq!((b(&A::InstallAndTrain, false), b(&A::Train, false), b(&A::TrainAgain, false)), (Some("Train…"), Some("Train…"), Some("Train again…")));
    assert_eq!(b(&A::Find, false), Some("Find defects…")); // opens the Find panel
    assert_eq!((b(&A::Stop, false), b(&A::Stop, true)), (Some("Show"), Some("Stop"))); // training / finding
    assert_eq!((b(&A::None, false), b(&A::InstallTools, false), b(&A::ShowImage("x".into()), false)), (None, None, None));
}

#[test]
fn rename_is_explicit() {
    let mut r = rig("/nonexistent/notes-ui-rename.IIQ");
    let set = notes::LabelSet { name: "rig-rename-a".into(), ..Default::default() };
    notes::save_project(&set).unwrap();
    r.notes.set = Some(set);
    r.notes.dialog = Some((super::Dialog::Rename("rig-rename-a".into()), Rect::from_min_size(pos2(500.0, 40.0), vec2(200.0, 28.0)), true));
    let ui = |n: &mut super::Notes, ui: &mut egui::Ui| n.dialog_ui(ui, false);
    r.frame_ui(vec![], ui);
    r.frame_ui(vec![], ui);
    r.frame_ui(vec![Event::Text("rig-rename-b".into())], ui); // replaces the selected name
    assert_eq!(r.notes.project(), Some("rig-rename-a")); // typing alone renames nothing
    let enter = |pressed| Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    r.frame_ui(vec![enter(true)], ui);
    r.frame_ui(vec![enter(false)], ui);
    assert_eq!((r.notes.project(), r.notes.dialog.is_none()), (Some("rig-rename-b"), true));
    let _ = std::fs::remove_file(notes::project_path("rig-rename-b"));
}

#[test]
fn select_first_suggestion() {
    let img = "/nonexistent/notes-ui-first-b.IIQ";
    let mut r = rig("/nonexistent/notes-ui-first-a.IIQ");
    (r.notes.set, r.notes.label) = (Some(notes::power_pole_template()), true); // 50 %
    r.frame(vec![]);
    let sugg = |id, score| Note { class: Some("bird-nest".into()), status: Status::Suggested { model: "m1".into(), score }, ..Note::new(id, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) };
    notes::save(std::path::Path::new(img), &[Note::new(1, Kind::Rect, [0.5, 0.5, 0.7, 0.7], [0; 4]), sugg(2, 0.3), sugg(3, 0.8), sugg(4, 0.9)]).unwrap();
    r.notes.select_first_suggestion();
    r.frame(vec![]); // this image has no suggestion: nothing selected, the request is used up
    assert_eq!((r.notes.sel, r.notes.first_sugg), (None, false));
    r.img = img; // app.rs asks again when it lands on the next image
    r.notes.select_first_suggestion();
    r.frame(vec![]);
    assert_eq!(r.notes.sel, Some(3)); // 2 is under the confidence
    assert!(r.notes.jump.is_some() && !r.notes.first_sugg);
    // without that request an image just opens: nothing selected, the view left alone
    (r.notes.sel, r.notes.jump, r.notes.path) = (None, None, None);
    r.frame(vec![]);
    assert_eq!((r.notes.sel, r.notes.jump), (None, None));
    r.drag(pos2(80.0, 90.0), pos2(80.0, 90.0)); // click a suggestion's edge (they share 0.1..0.2 of 800x600): zoom to it
    assert!(matches!(r.notes.sel, Some(3 | 4)) && r.notes.jump.is_some(), "{:?} {:?}", r.notes.sel, r.notes.jump);
    r.notes.list.clear();
    r.notes.save(); // removes the test's notes file
}

#[test]
fn screen_roundtrip() {
    let straight = pipeline::Adjustments { angle: 7.0, crop: Some([0.1, 0.2, 0.9, 0.8]), ..Default::default() };
    for (turns, adj) in (0..4).flat_map(|t| [(t, Default::default()), (t, straight.clone())]) {
        let fr = super::Frame {
            rect: egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0)),
            size: egui::vec2(11664.0, 8750.0),
            view: pipeline::gpu::View { scale: 0.13, offset: egui::vec2(31.0, -7.0), quarter_turns: turns },
            adj,
        };
        let uv = egui::pos2(0.41, 0.63);
        let back = fr.to_source(fr.to_screen(uv).unwrap());
        assert!((back - uv).length() < 1e-5, "turns {turns}: {back:?}");
    }
}
