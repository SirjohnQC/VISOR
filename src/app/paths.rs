//! Where config and logs live: `%APPDATA%\VISOR`, or beside the exe in
//! portable mode.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// A file of this name beside the exe asks for portable mode.
pub const PORTABLE_MARKER: &str = "visor.portable";

/// Whether `exe_dir` holds a portable install: a `visor.portable` marker, or
/// a `config.toml` (someone already keeps the config there).
pub fn is_portable(exe_dir: &Path) -> bool {
    exe_dir.join(PORTABLE_MARKER).is_file() || exe_dir.join("config.toml").is_file()
}

/// The folder for config and logs, given the exe's folder and `%APPDATA%`.
pub fn choose_data_dir(exe_dir: Option<&Path>, appdata: Option<&str>) -> PathBuf {
    match exe_dir {
        Some(dir) if is_portable(dir) => dir.to_path_buf(),
        _ => PathBuf::from(appdata.unwrap_or(".")).join("VISOR"),
    }
}

/// The folder for config and logs, decided once per run: a marker created
/// while VISOR runs must not split its files across two folders.
pub fn data_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let exe = std::env::current_exe().ok();
        let appdata = std::env::var("APPDATA").ok();
        choose_data_dir(exe.as_deref().and_then(Path::parent), appdata.as_deref())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh empty folder under the system temp folder.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("visor-paths-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_plain_exe_folder_uses_appdata() {
        let dir = scratch("plain");
        assert_eq!(
            choose_data_dir(Some(&dir), Some(r"C:\Users\u\AppData\Roaming")),
            PathBuf::from(r"C:\Users\u\AppData\Roaming").join("VISOR")
        );
    }

    #[test]
    fn a_marker_or_a_config_beside_the_exe_makes_it_portable() {
        for file in [PORTABLE_MARKER, "config.toml"] {
            let dir = scratch(file);
            std::fs::write(dir.join(file), "").unwrap();
            assert_eq!(
                choose_data_dir(Some(&dir), Some(r"C:\AppData")),
                dir,
                "{file}"
            );
        }
    }

    #[test]
    fn a_folder_named_like_the_marker_does_not_count() {
        let dir = scratch("folder");
        std::fs::create_dir_all(dir.join(PORTABLE_MARKER)).unwrap();
        assert!(!is_portable(&dir));
    }
}
