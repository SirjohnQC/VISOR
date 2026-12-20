//! What might be stopping a standby wake. On 15 Dec 2026 nine wake inputs in
//! 25 s left the owner's display off, while a real mouse move woke it at once.
//! Windows drops injected input without saying so, for example while a
//! secure desktop or a higher-integrity window is in front. This logs what
//! was in front before each resend, so the next failure names its cause.

use super::broadcast;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW,
    OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::PWSTR;

/// Whether Windows recorded the last wake input as the newest input.
fn last_input_verdict(last_input: u32, sent: u32) -> &'static str {
    if sent == 0 {
        "no wake sent yet"
    } else if last_input == sent {
        "Windows recorded the wake input"
    } else if (last_input.wrapping_sub(sent) as i32) < 0 {
        "Windows did not record the wake input"
    } else {
        "newer input since the wake"
    }
}

pub(super) fn log_blockers() {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is initialised and its size field is set.
    let last_input = unsafe { GetLastInputInfo(&mut info) }
        .as_bool()
        .then_some(info.dwTime);
    let input = last_input.map_or("unknown", |last| {
        last_input_verdict(last, broadcast::wake_ticks()[0])
    });
    let (app, elevated) = foreground_app();
    tracing::info!(
        input,
        desktop = input_desktop(),
        foreground = app,
        elevated,
        "wake input check"
    );
}

/// The name of the desktop receiving input. Reading the secure desktop (lock
/// screen or admin prompt) is refused, which is itself the answer.
fn input_desktop() -> String {
    // SAFETY: the handle is closed below and not used after.
    let Ok(desk) =
        (unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) })
    else {
        return "not readable (secure desktop?)".into();
    };
    let mut name = [0u16; 64];
    let mut needed = 0u32;
    // SAFETY: the buffer and its byte length match.
    let read = unsafe {
        GetUserObjectInformationW(
            HANDLE(desk.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            std::mem::size_of_val(&name) as u32,
            Some(&mut needed),
        )
    };
    // SAFETY: `desk` came from OpenInputDesktop above.
    let _ = unsafe { CloseDesktop(desk) };
    if read.is_err() {
        return "unknown".into();
    }
    let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    String::from_utf16_lossy(&name[..len])
}

/// The foreground window's program, and whether it runs elevated. VISOR's
/// input cannot reach an elevated window.
fn foreground_app() -> (String, &'static str) {
    // SAFETY: no preconditions; a null window gives pid 0.
    let pid = unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid
    };
    if pid == 0 {
        return ("none".into(), "n/a");
    }
    // SAFETY: the handle is closed below and not used after.
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return (format!("pid {pid} (no access)"), "unknown");
    };
    let mut path = [0u16; 260];
    let mut len = path.len() as u32;
    // SAFETY: `len` holds the buffer's length in characters.
    let named = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
    };
    let app = if named.is_ok() {
        let path = String::from_utf16_lossy(&path[..len as usize]);
        path.rsplit('\\').next().unwrap_or(&path).to_string()
    } else {
        format!("pid {pid}")
    };
    let elevated = is_elevated(process);
    // SAFETY: `process` came from OpenProcess above.
    let _ = unsafe { CloseHandle(process) };
    (app, elevated)
}

fn is_elevated(process: HANDLE) -> &'static str {
    let mut token = HANDLE::default();
    // SAFETY: `token` is written on success and closed below.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.is_err() {
        return "unknown (token refused, likely elevated)";
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0u32;
    // SAFETY: the buffer is one TOKEN_ELEVATION and its size is passed.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    };
    // SAFETY: `token` came from OpenProcessToken above.
    let _ = unsafe { CloseHandle(token) };
    match (read.is_ok(), elevation.TokenIsElevated != 0) {
        (false, _) => "unknown",
        (true, true) => "yes",
        (true, false) => "no",
    }
}

#[cfg(test)]
mod tests {
    use super::last_input_verdict;

    #[test]
    fn the_last_input_tick_shows_whether_windows_took_the_wake() {
        assert_eq!(last_input_verdict(500, 0), "no wake sent yet");
        assert_eq!(
            last_input_verdict(500, 500),
            "Windows recorded the wake input"
        );
        assert_eq!(
            last_input_verdict(400, 500),
            "Windows did not record the wake input"
        );
        assert_eq!(last_input_verdict(600, 500), "newer input since the wake");
        // Across the 49.7-day tick wrap.
        assert_eq!(
            last_input_verdict(5, u32::MAX - 5),
            "newer input since the wake"
        );
    }
}
