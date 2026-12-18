//! The files and folders you opened lately, kept in `recent.json`.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX: usize = 15;

#[derive(Default, Serialize, Deserialize)]
pub struct Recent {
    #[serde(default)]
    pub files: Vec<PathBuf>,
    #[serde(default)]
    pub folders: Vec<PathBuf>,
}

fn file() -> PathBuf {
    crate::config::user_settings().with_file_name("recent.json")
}

/// Newest first, no repeats.
fn push(list: &mut Vec<PathBuf>, path: &Path) {
    list.retain(|p| p != path);
    list.insert(0, path.to_path_buf());
    list.truncate(MAX);
}

impl Recent {
    pub fn load() -> Self {
        fs::read_to_string(file())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        if let Some(dir) = file().parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(file(), serde_json::to_string_pretty(self).unwrap_or_default());
    }

    pub fn add_file(&mut self, path: &Path) {
        push(&mut self.files, path);
        self.save();
    }

    pub fn add_folder(&mut self, path: &Path) {
        push(&mut self.folders, path);
        self.save();
    }

    pub fn clear(&mut self) {
        *self = Recent::default();
        self.save();
    }

    /// Entries whose file or folder is still there.
    pub fn existing(list: &[PathBuf]) -> Vec<&PathBuf> {
        list.iter().filter(|p| p.exists()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_newest_first_without_repeats() {
        let mut list = vec![];
        for name in ["a", "b", "a"] {
            push(&mut list, Path::new(name));
        }
        assert_eq!(list, [PathBuf::from("a"), PathBuf::from("b")]);
        for i in 0..30 {
            push(&mut list, Path::new(&i.to_string()));
        }
        assert_eq!(list.len(), MAX);
        assert_eq!(list[0], PathBuf::from("29"));
    }
}
