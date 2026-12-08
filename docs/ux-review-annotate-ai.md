# Rawsight — Annotate + AI Studio UX review (first-time, non-ML inspector)

Build: `main` @ 6a38ebc, release, scratch copy + scripted-input harness (no product code changed).
Run: temp HOME, APFS clones of 8 IIQs in 3 "flights" (`flightA` 4, `flightB` 2, `flightC` 2).
Fixtures for the AI half (real training needs a ~1 GB install): 136 "Rust / corrosion" + 38 "Bird nest" labels, 3 pending
suggestions (91 / 62 / 31 %), one dataset version, one fake `.rsmodel` (meta OK, ONNX invalid → also shows the load-error UX).
Screenshots: `review/shots/NN-*.png` (2800×1784, 2× of a 1400×892 window). Shot numbers are cited as **[S07]**.
Harness note: a shot is saved one frame after it is requested, so 10–13 show the state *after* the next scripted key
(10 = after the first D, 11 = after the second D, 13 = after Esc). The box popover did not render under the harness; the
expected popover is in the sibling shot `side-session-notes/…/annotate-shots/3-box-popover.jpg`.

---

## (a) Today's journey — numbered, with step counts

"Step" = one click, key press or typed field. ★ = no on-screen hint leads you there.

| # | Goal | What the user does today | Steps | Places |
|---|------|--------------------------|------:|--------|
| 1 | Open the survey | ⇧⌘O / drag a folder **[S01]** | 1–2 | viewer |
| 2 | Find labelling ★ | Hover the 8 unlabelled toolbar icons until "Annotate (N)" shows **[S02]** | 1–8 | toolbar |
| 3 | Make a project | Panel says "None" → *New project…* → click name field (not focused) → type → *Create* **[S03–S05]** | 4 | panel popup |
| 4 | Fix classes | ✎ → edit name / key / colour per class → *Done* (or ✓ — same thing, two buttons) **[S27]** | 2 + n | panel |
| 5 | Box a defect | drag → popover → pick chip or 1–9 → *Done* / ⌘↩ | 2–3 / box | image + popover |
| 6 | Survey note | click → type → ⌘↩ (a pin never has a class; boxes can be "Note" too) | 3 | image + popover |
| 7 | Mark image done | D → toast + auto-next **[S10, S11]** (D only works in Annotate) | 1 | viewer |
| 8 | See progress | Filter bar + "1 / 4 done" — **only while Annotate is on**; Esc hides it all **[S13]** | 0 | filmstrip |
| 9 | "Can I train yet?" ★ | A → Overview → read classes + Check list → Train tab for the real block reason **[S14–S16]** | 2–3 | Studio |
| 10 | Train | A → Train → *Install tools & train* → wait (Studio modal blocks the viewer) | 3 | Studio |
| 11 | Check the model | Models → read mAP50 / mAP50-95 → radio = active, row click = details **[S18]** | 1–2 | Studio |
| 12 | Try it on one image | *either* close Studio → N → *Suggest boxes* (panel) *or* A → Detect → *Detect on this image* **[S19]** | 3 | panel **or** Studio |
| 13 | Review suggestions | S / ↩ / ⌫ or on-image ✓ ✕; slider; *Accept all shown* **[S24–S26]** | 1–2 / box | image + panel |
| 14 | Detect a new flight ★ | open flight in viewer → A → sidebar-bottom folder menu → *Add "<flight>"* → Detect → *All N images* (re-runs every old folder too) → wait → *Review* → lands **outside** Annotate **[S22]** → N → S… | 9+ | viewer → Studio → viewer → panel |
| 15 | Retrain | A → Train → *Train* (no "what's new since the last model") | 3 | Studio |
| 16 | Export / import model | A → Models → ⇪ → save dialog · *Import…* → open dialog | 4 / 3 | Studio |
| 17 | Rename / delete project | N → ✎ → edit name / *Delete project…* → *Delete* (not offered in Studio, which has its own *New project…*) | 3–4 | panel |

**Total to first trained model ≈ 20 steps + labelling; to "detect a new flight and review it" ≈ 9 steps across 4 surfaces.**
Labelling itself is fast (2–3 steps / box, 1 key / image). The friction is in the hand-offs: panel ↔ Studio ↔ viewer.

---

## (b) Findings, ranked by impact

Impact = how often it hits × how badly it confuses a non-ML user. Each: evidence · code · fix (prefer remove/merge).

### 1. Detecting a new flight is a 9-step detour, and re-detects everything  ★★★
Evidence: [S19] "All 8 images" = every project folder, done images included; a new flight must first be added through the
hidden folder menu at the bottom of the Studio sidebar [S20]. `Detect` only knows project folders.
Code: `app/src/ai/view.rs:831-832` (`run = Some(self.scope_files())`), `app/src/ai/view.rs:189` (folders menu), `app/src/ai/mod.rs:347`.
Fix: in the Annotate panel's AI card, add **"Find defects in this folder (N to label · ≈ t)"** that runs on the *open folder's
not-done images* and adds the folder to the project. Drop the Detect tab (see d). Re-running on done images is never useful.

### 2. "Review" drops you outside Annotate: no panel, no keys, low-score junk shown  ★★★
Evidence: [S22] after *Review*: no panel, S / ↩ / ⌫ do nothing, the 31 % box (below the 50 % slider) is drawn.
Code: `app/src/app.rs:1755` (`picked` → `go(i)` without `set_label(true)`), `app/src/notes.rs:308` (`shown` filters only `if self.label`).
Fix: `picked` also calls `set_label(true)` and sets the filter to *Suggestions*. Apply the confidence filter in `shown()` always.

### 3. Two "how many labels" numbers that disagree  ★★★
Evidence: panel "Rust / corrosion **136/100**" green [S24] vs Studio Overview "**110/100**" [S14]. Panel counts labels in all
images; Studio counts only done images (what training uses). The user sees "ready" in the panel and is then blocked.
Code: `app/src/notes.rs:382` (`folder_counts`: `is_label`, no done check) via `app/src/notes.rs:1276`; Studio `app/src/ai/mod.rs:576`.
Fix: panel counts done images only (same rule as Studio), with "+26 in images not done yet" as the hover. One number everywhere.

### 4. "Can I train?" has no answer where you label; the real blocker is hidden and vague  ★★★
Evidence: panel only says "No trained model… Train one in AI Studio (A)" [S05]. Studio Overview says a class is "Ready" [S14] but
also "Too few done images to set some aside for validation. Mark more images done." — how many? (Rule: < 3 flights ⇒ ≥ 15 done
images, `crates/dataset/src/lib.rs:454-470`.) Train shows a different sentence for the same block.
Code: `app/src/ai/view.rs:407-408`, `app/src/ai/view.rs:463-464`, `app/src/notes.rs:1324-1326`.
Fix: one **Next step** line at the bottom of the panel, computed from the same health check: "Mark 11 more images done to train",
"Ready: train Rust / corrosion (A)", "42 new labels since your model — retrain". Numbers, not advice.

### 5. Two confidence controls with different scales and meanings  ★★
Evidence: panel "Confidence ≥ 50 %" filters live, 5–95 %, not saved [S24]; Studio Detect "Minimum score 0.50" *drops* boxes
permanently, 0.10–0.95, saved [S19]. Panel *Suggest* keeps everything ≥ 0.05; Studio detect keeps ≥ its slider.
Code: `app/src/notes.rs:1330`, `app/src/ai/view.rs:814`, `app/src/ai/mod.rs:537`.
Fix: one slider (the panel's), saved per project, used by every detect run as a live filter (always store ≥ `SUGGEST_MIN`).
Delete "Minimum score".

### 6. Suggestions below the slider stay pending forever  ★★
Evidence: after accepting 91 % and rejecting 62 %, "AI suggestions 0 of 1 shown", the image stays in the *Suggestions* filter
with a sparkle badge [S26]. *Accept all shown* leaves the hidden ones; D marks done with suggestions still pending (they are
neither labels nor negatives in training).
Code: `app/src/notes.rs:1333-1341`, `app/src/app.rs:401` (`toggle_done` ignores pending).
Fix: D on an image with pending suggestions rejects the hidden ones and asks once for shown ones ("2 suggestions not reviewed —
reject them and mark done?"). Rename *Accept all shown* → *Accept shown, reject the rest*.

### 7. After the last suggestion, the view is stuck zoomed on an empty spot  ★★
Evidence: [S26] 150 % on blank sky after ⌫; no "next image", no "now press D".
Code: `app/src/notes.rs:351-364` (`review` → `next_suggestion` false → nothing), `app/src/notes.rs:367`.
Fix: when the image has no shown suggestions left, fit the view and toast "Reviewed · D = done, → next image with suggestions".
Let S continue to the next image in the *Suggestions* filter.

### 8. A class key after *Done* relabels the box you just made  ★★
Evidence: drew a box (Broken insulator), ↩, pressed 2 to pick the next class → the *first* box became Rust / corrosion [S07].
The box stays selected after the popover closes.
Code: `app/src/notes.rs:461-469` (Enter only closes the edit), `app/src/notes.rs:464`.
Fix: closing the popover (↩ / ⌘↩ / *Done* / click-away) also clears `sel`. Keys then mean "class of the next box".

### 9. Esc throws away a box you just drew, and a second Esc leaves Annotate (progress disappears)  ★★
Evidence: drew a 2nd box, Esc to dismiss the popover → box gone (not in the notes file). Esc again → Annotate off, filter bar,
done badges and progress all vanish [S13]. Outside Annotate D does nothing and badges show a pin count for boxes.
Code: `app/src/notes.rs:444-449`, `app/src/notes.rs:742-746`, `app/src/app.rs:780`, `app/src/app.rs:1673`, `app/src/notes.rs:1437`.
Fix: Esc = close popover and **keep** the box (⌘Z removes it, like every editor). Leaving Annotate stays on N / ✕ only.
D works outside Annotate when a project is active (turns Annotate on).

### 10. Project lives in two places, created two ways  ★★
Evidence: panel *New project…* has the template switch and class editor; Studio sidebar *New project…* creates an empty project
and then says "add its defect classes in Annotate (N)". Rename / delete only in the panel; project picker in both.
Code: `app/src/notes.rs:1008`, `app/src/ai/view.rs:114-157`, `app/src/ai/mod.rs:389`, `app/src/ai/view.rs:283`.
Fix: the panel owns create / rename / classes / delete. Studio shows the project name read-only (switch = panel).

### 11. ML jargon where an inspector needs a yes/no  ★★
Evidence: "RF-DETR-M", "tiles", "Dataset versions", "epochs / batch / res / tile", "mAP50", "mAP50-95", "Active" radio vs row
selection [S16, S18]. Model names are timestamps.
Code: `app/src/ai/view.rs:483`, `:528-556`, `:595-645`, `:701-705`, `:730-738`, `:10-15`.
Fix: show **"Finds 61 % of defects"** (mAP50 as %), hover for the ML numbers; versions + Advanced folded into one *Details*
disclosure; model row = "7 Dec, 09:10 · 1 class · finds 61 %"; one model is always "in use" (newest), switching is in *Details*.

### 12. Studio opens on the last tab, so "Start labelling" is often not there  ★
Evidence: cold launch → A → Detect page [S29]; the big *Start labelling* only exists on Overview.
Code: `app/src/ai/mod.rs:46` (`Prefs.tab` persisted), `app/src/ai/view.rs:342`.
Fix: open on the page that matches the Next step (or just the merged *Train* page); don't persist the tab.

### 13. Delete is inconsistent  ★
Model / dataset delete = permanent `remove_file` / `remove_dir_all`; project delete = Trash.
Code: `app/src/ai/mod.rs:526-533` vs `app/src/notes.rs:996-1005`. Fix: `trash::delete` everywhere (already a dependency).

### 14. Import puts a model in the open project whatever it was trained for  ★
`Studio::import_model` copies into the current project's folder with no class check, while `train::import_model` (unused) routes
by `meta.project`. Code: `app/src/ai/mod.rs:508-515`, `crates/train/src/lib.rs:391`.
Fix: use `train::import_model`; if its classes aren't the project's, say which ones are unknown.

### 15. Raw error text  ★
"Couldn't load the model: Failed to load model because protobuf parsing failed." [S21]. Code: `app/src/ai/mod.rs:607`.
Fix: "This model file is damaged or from a newer Rawsight. Import it again or retrain." (raw text on hover).

### 16. Small polish
- Panel "New project" name field isn't focused when the popup opens — `app/src/notes.rs:1015` (Studio's is: `view.rs:134`).
- Filter bar shows "To label 4 · 0 / 4 done" with **no project** [S03] (done marks are per project) — `app/src/app.rs:1673`.
- "image · project / 100" column header is cryptic — `app/src/notes.rs:1157`; say "this image · ready / 100".
- The disabled AI card (button, slider, Accept all) takes ~⅓ of the panel before any model exists [S05] — collapse to one line.
- Edit mode has ✓ in the header **and** *Done* on Classes for the same action [S27] — keep one.
- Layout jump: the Detect error line pushes *Review* down under the cursor [S21].
- The "Done · no defects" toast wraps onto two lines [S13].

---

## (c) Proposed streamlined flow — "Label → Train → Find"

Principle: **the Annotate panel is home; it always shows the one next action.** Studio is only where a long job runs (train)
and where models are kept. Detection happens where you look at images.

```
 open folder ──► N (Annotate) ──► project? ──no──► [Create project] (template on, name focused, 1 field)
                      │                 yes
                      ▼
          drag box (class = last) · click = note · D = done → next
                      │
            panel "Next step" line updates live (same counts as Studio)
                      │
   "Mark 11 more images done"  →  "Ready to train Rust / corrosion  [Train…]"  → opens Studio › Train
                                                                     │  (one button; install folded in)
                                                                     ▼
                      model ready ─► toast "Model ready — finds 61 % of defects"  ─► Studio closes itself
                      │
   panel AI card:  [Suggest on this image]   [Find in this folder · 312 to label · ≈ 13 min]
                      │
            filter jumps to "Suggestions"; S next · ↩ accept · ⌫ reject; last one → fit + "D = done"
                      │
   D on an image with leftovers → "reject 2 unreviewed?"   → Next step: "48 new labels — Retrain"
```

Steps for the two key loops: first model ≈ **8** (open, N, create, label…, D…, Train, confirm install) instead of ≈ 20;
detect + review a new flight ≈ **3** (open folder, N, *Find in this folder*) instead of 9+.

### Annotate panel (right side, same glass style, top to bottom)

```
┌──────────────────────────────────────────┐
│ ⌗ Annotate  · Power poles – Customer A ✎ │   ✎ = rename / classes / delete (unchanged editor)
├──────────────────────────────────────────┤
│ CLASSES               this image · ready │
│ ● Note   pins & plain boxes         2    │   built-in, dim, at the bottom of the list instead
│ ● Broken insulator  [1]      –    3/100  │
│ ● Rust / corrosion  [2]      4  ✓110/100 │   one number = labels in DONE images (hover: +26 not done)
│ ● Bird nest         [4]      –   38/100  │
├──────────────────────────────────────────┤
│ IN THIS IMAGE (3)                        │
│ ● ⌗ Rust / corrosion                     │
│ ● ⌗ Rust / corrosion                     │
│ ● ⚲ "Lamp post leaning…"                 │
├──────────────────────────────────────────┤
│ AI · model 7 Dec, finds 61 %             │   one line when there is no model:
│ [✦ Suggest here] [⧉ Find in folder ≈13m] │   "AI: no model yet — see Next step"
│ Confidence ━━━━━●━━━━  50 %              │   one slider, saved per project, used everywhere
│ 2 suggestions · S next ↩ accept ⌫ reject │
│ [Accept shown, reject the rest]          │
├──────────────────────────────────────────┤
│ NEXT  ▸ Mark 11 more images done to train│   the single "what now" line (button when actionable)
│       132 / 480 done ▓▓▓▓░░░░░           │
├──────────────────────────────────────────┤
│ ⇪ Export folder annotations…             │
└──────────────────────────────────────────┘
```

### AI Studio (two pages instead of four)

```
┌───────────────┬──────────────────────────────────────────────────────────┐
│ ✦ AI Studio   │ Train                                              ⟳  ✕  │
│ Power poles – │                                                          │
│ Customer A    │  READY?                                                  │
│ (read-only)   │   ✓ Rust / corrosion   110 / 100                         │
│               │   ○ Bird nest           38 / 100  · left out             │
│ ▸ Train       │   ⚠ Mark 11 more images done (needs 15, or 3 flights)    │
│   Models      │   ⓘ 26 labels in images not done yet           [Show]    │
│               │                                                          │
│               │  [▶ Train]   1 class · 6 done images                     │
│               │              first time: downloads tools (≈1 GB)         │
│               │                                                          │
│               │  PROGRESS (while running / last run)                     │
│               │   epoch 12 / 50 ▓▓▓░░░░  · chart · log      [Stop]       │
│               │   ✓ Done — finds 61 % of defects. Now in use.            │
│               │                                                          │
│               │  ▸ Details  (epochs · batch · tile · dataset versions)   │
│ 📁 flightA +2 │                                                          │
│   8 images    │                                                          │
└───────────────┴──────────────────────────────────────────────────────────┘

 Models page:
   ● 7 Dec 2026, 09:10   1 class · finds 61 %   In use        [⇪] [🗑→Trash]
   ○ 6 Dec 2026, 17:40   1 class · finds 48 %   [Use]          [⇪] [🗑]
   [Import…]  (routes by the model's project; warns on unknown classes)
   ▸ Details: per class %, mAP50 / mAP50-95, tile, dataset version
```

---

## (d) Remove or merge

| Remove / merge | Into | Why |
|---|---|---|
| Studio **Detect** tab (Run card, Minimum score, Review list, tiles) | panel AI card (*Suggest here*, *Find in folder*) + filmstrip *Suggestions* filter | duplicate of Suggest; filmstrip already lists images with suggestions |
| Studio **Overview** tab | top of **Train** ("Ready?") | the health check only matters before training |
| Studio **New project…** + editable picker | panel (read-only name in Studio) | one place to create / rename / delete |
| Studio **Minimum score** slider | panel Confidence (saved per project) | two scales, two meanings |
| Panel "Suggest boxes" disabled card | one line "no model yet" | dead space before the first model |
| **Dataset versions** list + **Advanced** row | one *Details* disclosure | managed automatically; inspector never needs it |
| Models radio + row selection | "In use" + *Use* button, details in disclosure | two selection concepts |
| mAP50 / mAP50-95 as headline | "finds NN % of defects" (hover = mAP) | jargon |
| Header ✓ **and** *Done* in class editor | one *Done* | duplicate |
| "Note" row first in Classes | last, dimmed | it isn't a training class |
| `Studio::import_model` | `train::import_model` | duplicate, and the crate one routes correctly |
| Persisted Studio tab | always open on Train | hides the next action |

Nothing new is added beyond: the **Next step** line, **Find in this folder**, and the D-with-leftovers prompt.

---

## (e) Implementation plan — independent pieces by file ownership

Contract additions first (CTO, append-only, ~20 lines, so the pieces can run in parallel):

```rust
// app/src/ai/mod.rs (pub, used by notes.rs)
impl Studio {
    /// Run the active model on `files` (keeps >= SUGGEST_MIN). Same Err reasons as `suggest`.
    pub fn find(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) -> Result<(), &'static str>;
    /// One-line next action for the panel, from the same health scan the Studio uses.
    pub fn next_step(&self, project: &str) -> NextStep;   // MarkDone{more:usize} | Train{classes} | Retrain{new:usize} | Find | Working(f32)
    pub fn open_train(&mut self, ctx: &egui::Context);     // open on Train
}
// crates/dataset: pub fn done_needed(paths: &[&Path], val_frac: f32) -> usize  // 0 = enough for a validation split
// crates/notes:   LabelSet gets #[serde(default)] pub min_score: Option<f32>      // the one confidence slider, per project
```

| Piece | Owner files | Findings fixed | Size |
|---|---|---|---|
| **P1 · panel** | `app/src/notes.rs` | 3 (done-only counts), 4 (Next step line via `next_step`), 5 (slider saved in `LabelSet.min_score`, filter in `shown()` always), 6 (*Accept shown, reject the rest*), 7 (fit + toast after last suggestion), 8 (clear `sel` on close), 9 (Esc keeps box), 16 (focus name, header text, one-line AI card, single Done, Note row last), *Find in folder* button → `Studio::find` | M |
| **P2 · viewer flow** | `app/src/app.rs` (keys, filmstrip, filter bar, `picked`) | 2 (`picked` → Annotate + *Suggestions* filter), 6 (D with pending → prompt / auto-reject hidden), 9 (D outside Annotate turns it on), 16 (no filter bar without project; badge icon by kind), S → next image in *Suggestions* | S |
| **P3 · Studio** | `app/src/ai/{mod,view,kit}.rs` | 1 (drop Detect tab; implement `find`, scope = given files, add folder to project), 4 (numeric validation message via `dataset::done_needed`), 10 (project read-only, remove create), 11 (plain-language metrics, Details disclosure), 12 (no persisted tab), 13 (Trash), 14 (`train::import_model` + class check), 15 (friendly load error), `next_step`, `open_train` | M |
| **P4 · crates** | `crates/dataset`, `crates/notes` | `done_needed`, `LabelSet.min_score` (+ tests) | XS |

Order: P4 + contract stubs (CTO, minutes) → P1, P2, P3 in parallel → one smoke run with the scripted harness
(`side-session-notes/…/label-flow-e2e-harness.patch` + this review's `scratchpad/src/app/src/e2e.rs`, which adds
`drag / move / down / up / type / key cmd+X`; clicks must span frames or popups ignore them).

Not proposed (stay lean): onboarding tour, tooltips on every icon, a separate "review queue" view, batch class edit,
per-class confidence.
