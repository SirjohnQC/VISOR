//! The tuning window's Win32 class and window procedure.

use super::*;
use windows::Win32::UI::WindowsAndMessaging::{CS_DBLCLKS, WM_LBUTTONDBLCLK};

pub(super) fn register_class() {
    use std::sync::OnceLock;
    static REGISTERED: OnceLock<()> = OnceLock::new();
    REGISTERED.get_or_init(|| {
        let name = wide(CLASS_NAME);
        // SAFETY: `name` outlives the call; the cursor is a system resource.
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            lpszClassName: PCWSTR(name.as_ptr()),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            ..Default::default()
        };
        // SAFETY: `wc` is fully initialised and `name` is still alive.
        if unsafe { RegisterClassW(&wc) } == 0 {
            tracing::error!("RegisterClassW failed for the tuning window class");
        }
    });
}

/// # Safety
/// Called by Windows with valid message parameters.
pub(super) unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    // SAFETY: the pointer stored in GWLP_USERDATA is the `Box<TuningWindow>`
    // handed to CreateWindowExW, which the caller keeps alive for as long as
    // the window exists.
    unsafe {
        if msg == WM_NCCREATE {
            let cs = l.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !cs.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
            return DefWindowProcW(hwnd, msg, w, l);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TuningWindow;
        let this = ptr.as_ref();

        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                if let Some(this) = this {
                    this.paint();
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            // The client can still change size under us (DPI moves, a theme
            // change). A render target left at the old size stretches or
            // clips everything, so follow it.
            WM_SIZE => {
                if let Some(this) = this
                    && let Some(r) = this.renderer.borrow().as_ref()
                {
                    let w = (l.0 & 0xFFFF) as u32;
                    let h = ((l.0 >> 16) & 0xFFFF) as u32;
                    if w > 0 && h > 0 {
                        let _ = r.target.Resize(&D2D_SIZE_U {
                            width: w,
                            height: h,
                        });
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if let Some(this) = this {
                    let x = (l.0 & 0xFFFF) as i16 as f32;
                    let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
                    this.drag_to(x, y);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if let Some(this) = this {
                    this.end_drag();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if let Some(this) = this {
                    let x = (l.0 & 0xFFFF) as i16 as f32;
                    let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
                    if msg != WM_LBUTTONDBLCLK || !this.edit_timing_at(x, y) {
                        this.cancel_text_editor();
                        this.on_click(x, y);
                    }
                }
                LRESULT(0)
            }
            // Closing hides to the tray; VISOR keeps running. Quitting is a
            // separate, deliberate act from the tray menu or the footer.
            WM_CLOSE => {
                if let Some(this) = this {
                    this.hide();
                }
                LRESULT(0)
            }
            WM_DESTROY => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}
