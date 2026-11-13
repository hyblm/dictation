use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Serialize, de::DeserializeOwned};

/// The two binaries share directory layout and model-path resolution, not their
/// configuration schemas or inference pipelines.
pub struct AppDirs {
    config: PathBuf,
    data: PathBuf,
}

impl AppDirs {
    pub fn new() -> Result<Self, Box<dyn Error>> {
        let dirs = Self {
            config: dirs::config_dir()
                .ok_or("could not determine XDG config directory")?
                .join("dictation"),
            data: dirs::data_dir()
                .ok_or("could not determine XDG data directory")?
                .join("dictation"),
        };
        fs::create_dir_all(&dirs.config)?;
        fs::create_dir_all(dirs.data.join("models"))?;
        Ok(dirs)
    }

    pub fn config<T>(&self, name: &str) -> Result<T, Box<dyn Error>>
    where
        T: Default + DeserializeOwned + Serialize,
    {
        let path = self.config.join(name);
        match fs::read_to_string(&path) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let config = T::default();
                fs::write(path, toml::to_string_pretty(&config)?)?;
                Ok(config)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub fn model_path(&self, model: &Path) -> PathBuf {
        if model.is_absolute() || model.exists() {
            model.to_path_buf()
        } else {
            self.data.join("models").join(model)
        }
    }

    pub fn recordings(&self) -> Result<PathBuf, Box<dyn Error>> {
        let path = self.data.join("recordings");
        fs::create_dir_all(&path)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Default, Deserialize, Serialize)]
    struct Config {
        value: u8,
    }

    struct Fixture(AppDirs);

    impl Fixture {
        fn new() -> Self {
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir()
                .join(format!("dictation-dirs-{}-{unique}", std::process::id()));
            fs::create_dir(&root).unwrap();
            Self(AppDirs {
                config: root.clone(),
                data: root,
            })
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0.config).unwrap();
        }
    }

    #[test]
    fn config_creates_defaults_then_reads_existing_values_and_reports_bad_toml() {
        let fixture = Fixture::new();
        let dirs = &fixture.0;
        assert_eq!(dirs.config::<Config>("test.toml").unwrap().value, 0);
        let path = dirs.config.join("test.toml");
        fs::write(&path, "value = 7\n").unwrap();
        assert_eq!(dirs.config::<Config>("test.toml").unwrap().value, 7);
        fs::write(&path, "invalid toml!").unwrap();
        assert!(dirs.config::<Config>("test.toml").is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "invalid toml!");
    }

    #[test]
    fn model_paths_and_recordings_share_the_app_data_directory() {
        let fixture = Fixture::new();
        let dirs = &fixture.0;
        assert_eq!(
            dirs.model_path(Path::new("model.bin")),
            dirs.data.join("models/model.bin")
        );
        let absolute = std::env::current_exe().unwrap();
        assert_eq!(dirs.model_path(&absolute), absolute);
        assert_eq!(dirs.model_path(Path::new(".")), PathBuf::from("."));
        assert!(!dirs.data.join("recordings").exists());
        assert!(dirs.recordings().unwrap().is_dir());
    }
}
