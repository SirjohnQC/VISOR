//! VISOR as an installed-anywhere app: where its files live, starting with
//! Windows, and running once per user session.

pub mod autostart;
pub mod instance;
pub mod paths;
pub mod wake_images;

/// The argument the Run value passes, so a launch at logon can be told apart
/// from one by hand (in the log, for now).
pub const AUTOSTART_ARG: &str = "--autostart";

/// Whether this launch came from the Run value. The first argument is the
/// program itself and is skipped.
pub fn launched_by_autostart(args: impl IntoIterator<Item = String>) -> bool {
    args.into_iter().skip(1).any(|a| a == AUTOSTART_ARG)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_the_autostart_argument_marks_a_logon_launch() {
        assert!(launched_by_autostart(args(&["visor.exe", "--autostart"])));
        assert!(!launched_by_autostart(args(&["visor.exe"])));
        assert!(
            !launched_by_autostart(args(&["--autostart"])),
            "argv[0] is the program"
        );
        assert!(!launched_by_autostart(args(&["visor.exe", "--autostarts"])));
    }
}
