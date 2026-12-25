//! The local models on this Mac, with the download and the deletion that may be running.

use std::collections::{HashMap, HashSet};

use crate::models::LocalModel;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Presence {
    Installed,
    /// The fraction downloaded.
    Downloading(f64),
    /// Counts as gone, so nothing selects or loads it meanwhile.
    Deleting,
}

/// A model that is neither installed nor in progress has no entry. One download and one deletion run at a time.
pub struct ModelLibrary {
    models: HashMap<LocalModel, Presence>,
}

impl ModelLibrary {
    pub fn new(installed: HashSet<LocalModel>) -> Self {
        let mut library = Self {
            models: HashMap::new(),
        };
        library.set_installed(installed);
        library
    }

    pub fn installed(&self) -> HashSet<LocalModel> {
        LocalModel::ALL
            .into_iter()
            .filter(|&model| self.is_installed(model))
            .collect()
    }

    pub fn is_installed(&self, model: LocalModel) -> bool {
        self.models.get(&model) == Some(&Presence::Installed)
    }

    /// The model and the fraction downloaded.
    pub fn download(&self) -> Option<(LocalModel, f64)> {
        self.models
            .iter()
            .find_map(|(&model, presence)| match presence {
                Presence::Downloading(progress) => Some((model, *progress)),
                Presence::Installed | Presence::Deleting => None,
            })
    }

    pub fn deleting(&self) -> Option<LocalModel> {
        self.models
            .iter()
            .find_map(|(&model, presence)| (*presence == Presence::Deleting).then_some(model))
    }

    pub fn start_download(&mut self, model: LocalModel) -> bool {
        if self.download().is_some() || self.models.contains_key(&model) {
            return false;
        }
        self.models.insert(model, Presence::Downloading(0.0));
        true
    }

    pub fn download_progressed(&mut self, progress: f64) {
        for presence in self.models.values_mut() {
            if let Presence::Downloading(reported) = presence {
                *reported = progress;
            }
        }
    }

    /// `installed` is what the disk holds now.
    pub fn download_finished(&mut self, installed: HashSet<LocalModel>) {
        self.models
            .retain(|_, presence| !matches!(presence, Presence::Downloading(_)));
        self.set_installed(installed);
    }

    pub fn start_deletion(&mut self, model: LocalModel) -> bool {
        if self.deleting().is_some() || !self.is_installed(model) {
            return false;
        }
        self.models.insert(model, Presence::Deleting);
        true
    }

    /// `installed` is what the disk holds now.
    pub fn deletion_finished(&mut self, installed: HashSet<LocalModel>) {
        self.models
            .retain(|_, presence| *presence != Presence::Deleting);
        self.set_installed(installed);
    }

    fn set_installed(&mut self, installed: HashSet<LocalModel>) {
        self.models
            .retain(|_, presence| *presence != Presence::Installed);
        for model in installed {
            self.models.entry(model).or_insert(Presence::Installed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(models: &[LocalModel]) -> ModelLibrary {
        ModelLibrary::new(models.iter().copied().collect())
    }

    #[test]
    fn one_download_at_a_time() {
        let mut library = library(&[LocalModel::Base]);
        assert!(!library.start_download(LocalModel::Base));
        assert!(library.start_download(LocalModel::Tiny));
        assert!(!library.start_download(LocalModel::Small));
        library.download_progressed(0.5);
        assert_eq!(library.download(), Some((LocalModel::Tiny, 0.5)));
        library.download_finished([LocalModel::Base, LocalModel::Tiny].into());
        assert!(library.is_installed(LocalModel::Tiny) && library.download().is_none());
    }

    #[test]
    fn a_model_being_deleted_counts_as_gone() {
        let mut library = library(&[LocalModel::Base, LocalModel::ParakeetUltra]);
        assert!(library.start_deletion(LocalModel::Base));
        assert!(!library.is_installed(LocalModel::Base));
        assert!(!library.start_deletion(LocalModel::ParakeetUltra));
        assert!(!library.start_download(LocalModel::Base));
        assert!(library.start_download(LocalModel::Tiny));
        library.download_finished([LocalModel::Base, LocalModel::Tiny].into());
        assert!(!library.is_installed(LocalModel::Base));
        library.deletion_finished([LocalModel::Tiny, LocalModel::ParakeetUltra].into());
        assert_eq!(library.deleting(), None);
        assert!(library.is_installed(LocalModel::Tiny) && !library.is_installed(LocalModel::Base));
    }

    #[test]
    fn a_model_that_is_downloading_or_missing_cannot_be_deleted() {
        let mut library = library(&[LocalModel::Base]);
        assert!(!library.start_deletion(LocalModel::Small));
        assert!(library.start_download(LocalModel::Small));
        assert!(!library.start_deletion(LocalModel::Small));
    }
}
