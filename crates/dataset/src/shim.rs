//! ponytail: stand-in for the PLAN §9.2 `notes` additions (`Note.class`,
//! `Note.status`, `LabelSet`, `Class`) until the ai-labels session lands them.
//! When it does: delete this file and in lib.rs replace `mod shim; use shim::…`
//! with `use notes::{Kind, LabelSet, Note, Status};` and `shim::load` with
//! `notes::load`. Nothing else in lib.rs changes; in tests.rs use `notes::Class`
//! and build the `Note`s of `label_selection` with `notes::Note::new`.

use serde::{Deserialize, Serialize};
use std::path::Path;

pub use notes::Kind;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")] // as in ai-labels' work in progress
pub enum Status {
    #[default]
    Manual,
    Suggested { model: String, score: f32 },
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Class {
    pub id: String,
    pub name: String,
    pub color: [u8; 4],
    #[serde(default)]
    pub key: Option<char>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LabelSet {
    pub name: String,
    pub classes: Vec<Class>,
}

/// The fields of `notes::Note` this crate reads.
#[derive(Clone, Debug, Deserialize)]
pub struct Note {
    pub kind: Kind,
    pub pos: [f32; 4],
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub status: Status,
}

/// Same file as `notes::load`, read with the contract fields.
pub fn load(img: &Path) -> Vec<Note> {
    #[derive(Deserialize)]
    struct F {
        notes: Vec<Note>,
    }
    std::fs::read(notes::file_for(img)).ok().and_then(|b| serde_json::from_slice::<F>(&b).ok()).map(|f| f.notes).unwrap_or_default()
}
