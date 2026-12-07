//! The one scan of the notes files (docs/ux-simplify-ai-annotate.md §4.3): every image's
//! `notes::ImageState` in the project's folders and the open folder. The Studio fills it in the
//! background (`jobs::ensure_scan`) and re-reads single images after edits (`Studio::update_image`);
//! the Studio, the Annotate panel and the filter bar all read it.

use notes::ImageState;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct ProjectIndex {
    /// The project `done` is read in (None: nothing is done).
    pub(super) project: Option<String>,
    /// The threshold `pending` is counted at (the project's slider).
    pub(super) min: f32,
    /// Images in the project's folders, in scan order: what the Studio trains on.
    pub(super) files: Vec<PathBuf>,
    states: HashMap<PathBuf, ImageState>,
    /// Images re-read since the running scan started: its older copy must not win.
    pub(super) fresh: HashSet<PathBuf>,
}

impl ProjectIndex {
    pub(super) fn new(project: Option<String>, min: f32) -> Self {
        ProjectIndex { project, min, ..Default::default() }
    }

    /// The project the index is for (None: no project).
    pub fn project(&self) -> Option<&str> {
        self.project.as_deref()
    }

    /// `p`'s state, None until the scan has read it.
    pub fn get(&self, p: &Path) -> Option<&ImageState> {
        self.states.get(p)
    }

    /// Images of the project's folders the scan has read, in scan order.
    pub(super) fn project_images(&self) -> impl Iterator<Item = (&PathBuf, &ImageState)> {
        self.files.iter().filter_map(|f| Some((f, self.states.get(f)?)))
    }

    /// Re-read `p` (one notes file). True = its state changed.
    pub(super) fn update(&mut self, p: &Path) -> bool {
        let s = notes::image_state(p, self.project.as_deref(), self.min);
        self.fresh.insert(p.to_path_buf());
        self.states.insert(p.to_path_buf(), s.clone()).as_ref() != Some(&s)
    }

    pub(super) fn insert(&mut self, p: PathBuf, s: ImageState) {
        self.states.insert(p, s);
    }

    /// A finished scan of the same project replaces the states, except those re-read since it started.
    pub(super) fn merge(&mut self, mut scan: ProjectIndex) {
        for p in self.fresh.drain() {
            if let Some(s) = self.states.remove(&p) {
                scan.states.insert(p, s);
            }
        }
        (self.files, self.states) = (scan.files, scan.states);
    }

    /// Labels per class (`Note::is_label`) over the project's folders and the open folder
    /// (`folder`, its images): [in done images (what training uses, as the Studio counts), in
    /// images not done yet]. Images not read yet count as empty.
    pub fn counts(&self, folder: &[PathBuf]) -> [BTreeMap<String, usize>; 2] {
        let open = folder.first().and_then(|f| f.parent());
        let mut m = [BTreeMap::new(), BTreeMap::new()];
        for s in self.files.iter().filter(|f| f.parent() != open).chain(folder).filter_map(|f| self.states.get(f)) {
            for (c, n) in &s.labels {
                *m[!s.done as usize].entry(c.clone()).or_insert(0) += n;
            }
        }
        m
    }
}
