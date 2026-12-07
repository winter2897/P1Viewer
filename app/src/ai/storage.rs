//! A project's folders on disk: its models and dataset versions, named after it
//! (`train::dir_name`), and the on-disk half of renaming or deleting a project.

use std::io;
use std::path::PathBuf;

/// `<user_dir>/datasets/<project>`, named like the models folder (`train::dir_name`).
pub fn datasets_dir(project: &str) -> PathBuf {
    iiq::user_dir(false).join("datasets").join(train::dir_name(project))
}

/// `train::models_dir()/<project>`: the project's trained models.
pub fn models_dir(project: &str) -> PathBuf {
    train::models_dir().join(train::dir_name(project))
}

/// Rename a project: the model / dataset folders named after it move first, then its file
/// (`notes::rename_project`). On error the folders move back unless the project file already
/// has the new name.
pub fn rename(old: &str, new: &str) -> io::Result<()> {
    let dirs = |n: &str| [models_dir(n), datasets_dir(n)];
    let mut moved = Vec::new();
    let mut res = Ok(());
    for (a, b) in dirs(old).into_iter().zip(dirs(new)) {
        if a.exists() && !b.exists() {
            if let Err(e) = std::fs::rename(&a, &b) {
                res = Err(e);
                break;
            }
            moved.push((a, b));
        }
    }
    let res = res.and_then(|_| notes::rename_project(old, new));
    // the name the project file has now wins; the folders follow it
    if res.is_err() && !notes::list_projects().iter().any(|n| n == new) {
        for (a, b) in moved.iter().rev() {
            let _ = std::fs::rename(b, a);
        }
    }
    res
}

/// The step of `delete` that failed; the steps before it are done, the ones after it not tried.
pub enum DeleteError {
    Labels(io::Error),
    DoneMarks(io::Error),
    Project(String),
}

/// Delete a project: with `labels` its boxes on the images (each notes file it changes is copied
/// to a "Labels of …" folder first), else only its done marks; then move the project file, its
/// models, dataset versions and that folder to the Trash.
pub fn delete(name: &str, labels: bool) -> Result<(), DeleteError> {
    let backup = iiq::user_dir(false).join(format!("Labels of {}", train::dir_name(name)));
    if labels {
        notes::strip_project(name, Some(&backup)).map_err(DeleteError::Labels)?;
    } else {
        // a later project of the same name must not inherit the done marks
        notes::forget_done(name).map_err(DeleteError::DoneMarks)?;
    }
    let paths: Vec<PathBuf> = [notes::project_path(name), models_dir(name), datasets_dir(name), backup].into_iter().filter(|p| p.exists()).collect();
    trash::delete_all(&paths).map_err(|e| e.to_string()).and_then(|_| notes::clear_active_project(name).map_err(|e| e.to_string())).map_err(DeleteError::Project)
}

#[cfg(test)]
mod tests {
    /// Same temp HOME as the other app tests (env vars are process-wide).
    #[test]
    fn rename_moves_folders_and_rolls_back() {
        let home = std::env::temp_dir().join(format!("p1v-test-{}", std::process::id()));
        std::env::set_var("HOME", &home);
        std::env::set_var("APPDATA", &home);
        let (a, b) = ("storage-test-a", "storage-test-b");
        notes::save_project(&notes::LabelSet { name: a.into(), ..Default::default() }).unwrap();
        for d in [super::models_dir(a), super::datasets_dir(a)] {
            std::fs::create_dir_all(&d).unwrap();
        }
        // an empty name fails in notes::rename_project: the folders come back
        assert!(super::rename(a, " ").is_err());
        assert!(super::models_dir(a).exists() && super::datasets_dir(a).exists());
        super::rename(a, b).unwrap();
        assert!(notes::list_projects().iter().any(|n| n == b));
        assert!(super::models_dir(b).exists() && super::datasets_dir(b).exists() && !super::models_dir(a).exists());
        for p in [notes::project_path(b), super::models_dir(b), super::datasets_dir(b)] {
            let _ = std::fs::remove_dir_all(&p).or_else(|_| std::fs::remove_file(&p));
        }
    }
}
