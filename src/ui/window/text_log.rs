//! Where every piece of text landed on the last paint, for the layout test.
//!
//! Off unless a test turns it on. A drawing rect says where text may go, not
//! where it went: a sentence that wraps onto a third line spills out of its
//! rect and over the next heading. So each entry is measured with
//! DirectWrite, as it is drawn, with the format's alignment and wrapping at
//! that moment.

use std::cell::RefCell;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_TEXT_METRICS, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat,
};

thread_local! {
    static LOG: RefCell<Option<Vec<(String, D2D_RECT_F)>>> = const { RefCell::new(None) };
}

/// Start recording on this thread.
#[cfg(test)]
pub(super) fn start() {
    LOG.with(|l| *l.borrow_mut() = Some(Vec::new()));
}

/// Stop recording and return what was drawn: the text and its inked extent.
#[cfg(test)]
pub(super) fn take() -> Vec<(String, D2D_RECT_F)> {
    LOG.with(|l| l.borrow_mut().take()).unwrap_or_default()
}

/// Note text drawn into `at` with `format`. Free when not recording.
pub(super) fn note(text: &[u16], format: &IDWriteTextFormat, at: &D2D_RECT_F) {
    let recording = LOG.with(|l| l.borrow().is_some());
    if !recording || text.is_empty() {
        return;
    }
    // SAFETY: the shared factory and a layout over a live slice; nothing is
    // kept past this call.
    let measured = unsafe {
        let dw: IDWriteFactory = match DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) {
            Ok(f) => f,
            Err(_) => return,
        };
        let Ok(layout) = dw.CreateTextLayout(text, format, at.right - at.left, at.bottom - at.top)
        else {
            return;
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut m).is_err() {
            return;
        }
        m
    };
    let rect = D2D_RECT_F {
        left: at.left + measured.left,
        top: at.top + measured.top,
        right: at.left + measured.left + measured.width,
        bottom: at.top + measured.top + measured.height,
    };
    let s = String::from_utf16_lossy(text);
    LOG.with(|l| {
        if let Some(v) = l.borrow_mut().as_mut() {
            v.push((s, rect));
        }
    });
}
