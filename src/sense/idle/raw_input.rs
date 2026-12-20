use super::wake_input::{self, Detail, Input};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RAWKEYBOARD, RAWMOUSE, RID_HEADER, RID_INPUT, RIDEV_INPUTSINK, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageTime, GetSystemMetrics, RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1, RI_MOUSE_HWHEEL,
    RI_MOUSE_WHEEL, SM_REMOTESESSION,
};

static REGISTERED: AtomicBool = AtomicBool::new(false);
// Store one more than the tick so a zero after GetTickCount wraps remains valid.
static LAST_DEVICE_INPUT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn register(hwnd: HWND) {
    // Remote desktop clients can supply input without local device events.
    // SAFETY: GetSystemMetrics reads the session flag without changing it.
    if unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0 {
        return;
    }
    // Generic desktop mouse and keyboard. Legacy input continues as normal.
    let devices = [2, 6].map(|usage| RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: usage,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    });
    // SAFETY: the slice and the live tray window are valid during registration.
    match unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32) } {
        Ok(()) => {
            REGISTERED.store(true, Ordering::Release);
            tracing::info!("watching Windows keyboard and mouse activity for wake decisions");
        }
        Err(error) => {
            tracing::warn!(%error, "could not corroborate Windows input with device activity")
        }
    }
}

pub(crate) fn note_event(lparam: LPARAM) {
    let handle = HRAWINPUT(lparam.0 as *mut _);
    let mut header = RAWINPUTHEADER::default();
    let size = size_of::<RAWINPUTHEADER>() as u32;
    let mut bytes = size;
    // SAFETY: WM_INPUT supplies the OS handle. The destination is sized for the
    // header, which suffices for ordinary input activity and Normal logging.
    let read = unsafe {
        GetRawInputData(
            handle,
            RID_HEADER,
            Some((&mut header as *mut RAWINPUTHEADER).cast()),
            &mut bytes,
            size,
        )
    };
    if read == size {
        // Use the message's time so queued activity cannot appear as recent input.
        let tick = unsafe { GetMessageTime() } as u32;
        LAST_DEVICE_INPUT.store(u64::from(tick) + 1, Ordering::Release);
        let now = Instant::now();
        let kind = match header.dwType {
            kind if kind == RIM_TYPEKEYBOARD.0 => Input::Keyboard,
            kind if kind == RIM_TYPEMOUSE.0 => Input::Mouse,
            _ => return,
        };
        let detail = wake_input::interest(now, matches!(kind, Input::Keyboard));
        if detail == Detail::Off {
            return;
        }
        if detail == Detail::Summary {
            wake_input::observe(now, kind);
        } else if let Some(input) = read_wake_input(handle, kind) {
            wake_input::observe(now, input);
        }
    }
}

fn read_wake_input(handle: HRAWINPUT, kind: Input) -> Option<Input> {
    let mut raw = RAWINPUT::default();
    let mut bytes = size_of::<RAWINPUT>() as u32;
    let offset = std::mem::offset_of!(RAWINPUT, data);
    // SAFETY: the handle was validated by the header read. The buffer has room
    // for either registered packet type. Check the size before reading its union.
    unsafe {
        let count = GetRawInputData(
            handle,
            RID_INPUT,
            Some((&mut raw as *mut RAWINPUT).cast()),
            &mut bytes,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if count == u32::MAX {
            return Some(kind);
        }
        match kind {
            Input::Keyboard if count as usize >= offset + size_of::<RAWKEYBOARD>() => {
                let key = raw.data.keyboard;
                (key.VKey != 255 && key.VKey != 0).then_some(Input::Key {
                    virtual_key: key.VKey,
                    scan_code: key.MakeCode,
                    extended: u32::from(key.Flags) & (RI_KEY_E0 | RI_KEY_E1) != 0,
                    released: u32::from(key.Flags) & RI_KEY_BREAK != 0,
                })
            }
            Input::Mouse if count as usize >= offset + size_of::<RAWMOUSE>() => {
                mouse_input(raw.data.mouse)
            }
            _ => Some(kind),
        }
    }
}

fn mouse_input(mouse: RAWMOUSE) -> Option<Input> {
    // SAFETY: the mouse union exposes the documented pair of u16 button fields.
    let buttons = unsafe { mouse.Anonymous.Anonymous };
    let flags = u32::from(buttons.usButtonFlags);
    if flags & (RI_MOUSE_WHEEL | RI_MOUSE_HWHEEL) != 0 {
        return Some(Input::Wheel {
            horizontal: flags & RI_MOUSE_HWHEEL != 0,
            delta: buttons.usButtonData as i16,
        });
    }
    let names = ["left", "right", "middle", "X1", "X2"];
    for (index, name) in names.into_iter().enumerate() {
        let pressed = 1 << (2 * index);
        let released = pressed << 1;
        if flags & (pressed | released) != 0 {
            return Some(Input::Button {
                name,
                released: flags & pressed == 0,
            });
        }
    }
    if mouse.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 != 0 {
        Some(Input::Movement { relative: None })
    } else if mouse.lLastX != 0 || mouse.lLastY != 0 {
        Some(Input::Movement {
            relative: Some((mouse.lLastX, mouse.lLastY)),
        })
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct DeviceInput {
    pub(super) registered: bool,
    pub(super) last_tick: Option<u32>,
}

pub(super) fn read() -> DeviceInput {
    DeviceInput {
        registered: REGISTERED.load(Ordering::Acquire),
        last_tick: LAST_DEVICE_INPUT
            .load(Ordering::Acquire)
            .checked_sub(1)
            .map(|tick| tick as u32),
    }
}
