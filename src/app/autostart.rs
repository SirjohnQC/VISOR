//! Start with Windows: a per-user `Run` value. No admin rights, and Windows
//! lists it under Settings > Apps > Startup, where it can also be turned off.
//!
//! The registry is the only record of whether it is on. The tray reads it
//! each time it shows the tick, so the tick cannot disagree with Windows.

use super::AUTOSTART_ARG;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, Result};

/// The per-user Run key, under `HKEY_CURRENT_USER`.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE_NAME: &str = "VISOR";

/// The Run value for `exe`: its full path, quoted because it may contain
/// spaces, then the autostart argument.
pub fn run_command(exe: &Path) -> String {
    format!("\"{}\" {AUTOSTART_ARG}", exe.display())
}

/// The exe a Run value starts: the quoted path, or everything up to the
/// first space when someone wrote it unquoted.
pub fn exe_of(value: &str) -> Option<PathBuf> {
    let value = value.trim();
    match value.strip_prefix('"') {
        Some(rest) => rest.find('"').map(|end| PathBuf::from(&rest[..end])),
        None => value.split_whitespace().next().map(PathBuf::from),
    }
}

/// What to write back at start-up, if anything, when autostart is on.
///
/// A value for this exe in another form is rewritten. A value for an exe
/// that no longer exists means VISOR was moved, so it is pointed here. A
/// value for another copy that still exists is left alone: that copy is the
/// one the user chose to start with Windows, and a second copy run by hand
/// (a fresh build, say) must not take it over.
pub fn corrected(value: &str, exe: &Path, exists: impl Fn(&Path) -> bool) -> Option<String> {
    let wanted = run_command(exe);
    match exe_of(value) {
        Some(recorded) if same_path(&recorded, exe) => (value != wanted).then_some(wanted),
        Some(recorded) if exists(&recorded) => None,
        _ => Some(wanted),
    }
}

/// Windows paths compare without regard to case.
fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

/// One `VISOR` value under a key in `HKEY_CURRENT_USER`. Tests point it at a
/// scratch key so they never touch the real Run key.
pub struct RunValue {
    subkey: HSTRING,
}

impl RunValue {
    /// The real one, which Windows reads at logon.
    pub fn user() -> Self {
        Self::at(RUN_KEY)
    }

    pub fn at(subkey: &str) -> Self {
        Self {
            subkey: HSTRING::from(subkey),
        }
    }

    pub fn read(&self) -> Option<String> {
        let mut bytes = 0u32;
        // A size query first, with no buffer.
        self.get(None, &mut bytes).ok().ok()?;
        if bytes == 0 {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
        self.get(Some(buf.as_mut_ptr().cast()), &mut bytes)
            .ok()
            .ok()?;
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    /// `RegGetValueW` for the value as a string, into `data` if given.
    fn get(
        &self,
        data: Option<*mut core::ffi::c_void>,
        bytes: &mut u32,
    ) -> windows::Win32::Foundation::WIN32_ERROR {
        // SAFETY: `data`, when given, points at a buffer of `*bytes` bytes
        // (the size the first query returned); the strings outlive the call.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &self.subkey,
                &HSTRING::from(VALUE_NAME),
                RRF_RT_REG_SZ,
                None,
                data,
                Some(bytes),
            )
        }
    }

    pub fn write(&self, value: &str) -> Result<()> {
        let wide: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` is a null-terminated UTF-16 string whose byte length
        // is passed with it; it outlives the call.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &self.subkey,
                &HSTRING::from(VALUE_NAME),
                REG_SZ.0,
                Some(wide.as_ptr().cast()),
                (wide.len() * 2) as u32,
            )
        }
        .ok()
    }

    /// Remove the value. Already gone counts as done.
    pub fn delete(&self) -> Result<()> {
        // SAFETY: plain strings that outlive the call.
        let result = unsafe {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, &self.subkey, &HSTRING::from(VALUE_NAME))
        };
        if result == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        result.ok()
    }

    /// Turn autostart on for `exe`, or off.
    pub fn set(&self, on: bool, exe: &Path) -> Result<()> {
        if on {
            self.write(&run_command(exe))
        } else {
            self.delete()
        }
    }

    /// At start-up: if autostart is on and points at an exe that has moved,
    /// point it here. Logged either way it changes.
    pub fn follow_moved_exe(&self, exe: &Path) {
        let Some(value) = self.read() else { return };
        let Some(fixed) = corrected(&value, exe, Path::exists) else {
            return;
        };
        match self.write(&fixed) {
            Ok(()) => {
                tracing::info!(from = %value, to = %fixed, "start with Windows: path updated")
            }
            Err(error) => tracing::warn!(%error, "start with Windows: could not update the path"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\VISOR\visor.exe";

    #[test]
    fn the_run_value_quotes_the_path_and_marks_the_launch() {
        assert_eq!(
            run_command(Path::new(EXE)),
            format!("\"{EXE}\" --autostart")
        );
    }

    #[test]
    fn the_exe_is_read_back_from_quoted_and_unquoted_values() {
        assert_eq!(
            exe_of(&run_command(Path::new(EXE))),
            Some(PathBuf::from(EXE))
        );
        assert_eq!(
            exe_of(r"C:\Tools\visor.exe --autostart"),
            Some(PathBuf::from(r"C:\Tools\visor.exe"))
        );
        assert_eq!(exe_of(r#""C:\broken"#), None, "unterminated quote");
        assert_eq!(exe_of("  "), None);
    }

    #[test]
    fn a_value_already_right_is_left_alone() {
        let value = run_command(Path::new(EXE));
        assert_eq!(corrected(&value, Path::new(EXE), |_| true), None);
        let other_case = value.to_lowercase();
        assert_eq!(
            corrected(&other_case, Path::new(EXE), |_| true),
            Some(value),
            "same exe, rewritten in the canonical form"
        );
    }

    #[test]
    fn a_moved_exe_is_followed() {
        let old = run_command(Path::new(r"D:\Old\visor.exe"));
        let new = Path::new(r"E:\USB\VISOR\visor.exe");
        assert_eq!(corrected(&old, new, |_| false), Some(run_command(new)));
    }

    #[test]
    fn another_copy_that_still_exists_keeps_autostart() {
        let installed = run_command(Path::new(EXE));
        let dev_build = Path::new(r"C:\src\VISOR\target\release\visor.exe");
        assert_eq!(corrected(&installed, dev_build, |_| true), None);
    }

    #[test]
    #[ignore = "writes a scratch key under HKEY_CURRENT_USER (never the Run key)"]
    fn the_value_round_trips_through_a_scratch_key() {
        let key = format!(r"Software\VISOR-test-{}", std::process::id());
        let run = RunValue::at(&key);
        let exe = Path::new(EXE);
        assert_eq!(run.read(), None);
        run.set(true, exe).unwrap();
        assert_eq!(run.read(), Some(run_command(exe)));
        run.set(false, exe).unwrap();
        assert_eq!(run.read(), None);
        run.delete().unwrap();
        // SAFETY: deletes only the scratch key this test created.
        let _ = unsafe {
            windows::Win32::System::Registry::RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key))
        };
    }
}
