use super::timing_edit::TimingField;
use super::{TuningWindow, wide};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject};
use windows::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETSEL};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, ES_AUTOHSCROLL, GetWindowTextW, SendMessageW, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_CHAR, WM_KEYDOWN, WM_NCDESTROY, WM_SETFONT, WS_BORDER, WS_CHILD, WS_TABSTOP,
    WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

const MAX_LENGTH: usize = 64;

#[derive(Clone, Copy)]
pub(super) enum EditTarget {
    Timing(TimingField),
    SpeakerAddress,
}

#[derive(Clone, Copy)]
pub(super) struct TextEditor {
    target: EditTarget,
    hwnd: HWND,
}

impl TuningWindow {
    pub(super) fn open_text_editor(
        &self,
        target: EditTarget,
        bounds: (f32, f32, f32, f32),
        value: &str,
    ) {
        self.cancel_text_editor();
        if let Err(error) = self.create_text_editor(target, bounds, value) {
            tracing::warn!(%error, "could not open the text editor");
            self.set_save_error(Some("Text editor unavailable.".into()));
        }
    }

    fn create_text_editor(
        &self,
        target: EditTarget,
        (left, top, right, bottom): (f32, f32, f32, f32),
        value: &str,
    ) -> windows::core::Result<()> {
        let value = wide(value);
        // The child shares the parent's thread and is destroyed before the boxed window.
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                PCWSTR(value.as_ptr()),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_BORDER
                    | WS_TABSTOP
                    | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                left as i32,
                top as i32,
                (right - left) as i32,
                (bottom - top) as i32,
                self.hwnd,
                None,
                None,
                None,
            )?;
            if !SetWindowSubclass(hwnd, Some(edit_proc), 1, self as *const Self as usize).as_bool()
            {
                let error = windows::core::Error::from_win32();
                let _ = DestroyWindow(hwnd);
                return Err(error);
            }
            self.text_editor.set(Some(TextEditor { target, hwnd }));
            let font = GetStockObject(DEFAULT_GUI_FONT);
            SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            SendMessageW(hwnd, EM_SETLIMITTEXT, WPARAM(MAX_LENGTH), LPARAM(0));
            let _ = SetFocus(hwnd);
            SendMessageW(hwnd, EM_SETSEL, WPARAM(0), LPARAM(-1));
        }
        Ok(())
    }

    pub(super) fn cancel_text_editor(&self) {
        if let Some(editor) = self.text_editor.take() {
            // The child may have the keyboard focus when Enter or Escape is pressed.
            unsafe {
                if GetFocus() == editor.hwnd {
                    let _ = SetFocus(self.hwnd);
                }
                let _ = DestroyWindow(editor.hwnd);
            }
            self.set_save_error(None);
        }
    }

    fn commit_text_editor(&self) {
        let Some(editor) = self.text_editor.get() else {
            return;
        };
        let mut text = [0; MAX_LENGTH + 1];
        // GetWindowTextW only writes into `text` and returns the length without the terminator.
        let len = unsafe { GetWindowTextW(editor.hwnd, &mut text) } as usize;
        let text = String::from_utf16_lossy(&text[..len]);
        let result = match editor.target {
            EditTarget::Timing(field) => {
                self.queue_timing_edit(field, &text).map_err(str::to_owned)
            }
            EditTarget::SpeakerAddress => self.settings.borrow_mut().set_speaker_address(&text),
        };
        match result {
            Ok(()) => self.cancel_text_editor(),
            Err(error) => self.set_save_error(Some(error)),
        }
    }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    window: usize,
) -> LRESULT {
    // The parent owns the editor and supplies a stable pointer until the child is destroyed.
    unsafe {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(edit_proc), id);
        } else if matches!(msg, WM_KEYDOWN | WM_CHAR) {
            let key = wparam.0;
            if key == VK_RETURN.0 as usize || key == VK_ESCAPE.0 as usize {
                if msg == WM_KEYDOWN {
                    let window = &*(window as *const TuningWindow);
                    if key == VK_RETURN.0 as usize {
                        window.commit_text_editor();
                    } else {
                        window.cancel_text_editor();
                    }
                }
                return LRESULT(0);
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}
