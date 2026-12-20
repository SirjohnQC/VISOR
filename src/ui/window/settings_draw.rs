//! The settings pages and the footer every page shares: layout, hit-testing
//! and drawing. What each row means lives in `settings`; this is only where
//! it goes on screen and what a click on it asks for.
//!
//! Layout from design doc §4 "Page two layout": a row is 58 tall (label
//! 0–15, caption 16–31, segments 34–58), rows are 6 apart, a section is 16
//! tall with 6 under it and 14 before it. Nothing is drawn at or below the
//! footer hairline: there is no scrollbar, so a row past it would be
//! unreachable. Hidden rows close up, so positions are computed, but from
//! one walk that both the painter and the hit test use.

use super::draw_kit::{centred, ghost, outline, text_at};
use super::settings::{Block, Choices, Field, Page, SettingsState, visible_blocks};
use super::text_edit::EditTarget;
use super::*;
use crate::config::Config;

/// First usable row, under the title bar's hairline.
const TOP: f32 = 52.0;
pub(super) const FOOTER_HAIRLINE: f32 = 654.0;
const SECTION_H: f32 = 16.0;
const SECTION_GAP: f32 = 6.0;
const SPEAKER_ADDRESS_H: f32 = 28.0;
const BEFORE_SECTION: f32 = 14.0;
pub(super) const ROW_H: f32 = 58.0;
const ROW_GAP: f32 = 6.0;
const CAPTION_DY: f32 = 16.0;
const SEG_DY: f32 = 34.0;
const SEG_GAP: f32 = 6.0;

/// The footer's two ghost buttons, left and right. On the instrument they are
/// Pause and Settings; on a settings page, Back and More.
pub(super) const FOOT_LEFT: (f32, f32, f32, f32) = (MARGIN, 662.0, MARGIN + 84.0, 690.0);
pub(super) const FOOT_RIGHT: (f32, f32, f32, f32) = (CONTENT_R - 100.0, 662.0, CONTENT_R, 690.0);

/// Each visible block of a page with its top edge.
pub(super) fn layout(page: Page, cfg: &Config) -> Vec<(Block, f32)> {
    let mut y = TOP;
    let mut first = true;
    visible_blocks(page, cfg)
        .into_iter()
        .map(|b| {
            if !matches!(b, Block::Row(_)) && !first {
                y += BEFORE_SECTION - ROW_GAP;
            }
            first = false;
            let top = y;
            let gap = if matches!(b, Block::Row(_)) {
                ROW_GAP
            } else {
                SECTION_GAP
            };
            y += block_height(b) + gap;
            (b, top)
        })
        .collect()
}

pub(super) fn block_height(block: Block) -> f32 {
    match block {
        Block::Section(_) => SECTION_H,
        Block::Row(_) => ROW_H,
        Block::SpeakerAddress => SPEAKER_ADDRESS_H,
    }
}

pub(super) fn speaker_address_rect(top: f32) -> (f32, f32, f32, f32) {
    (
        CONTENT_R - 168.0,
        top + 1.0,
        CONTENT_R,
        top + SPEAKER_ADDRESS_H - 1.0,
    )
}

/// Where segment `i` of `n` is drawn in a row whose top is `y`. Segments
/// share the content column evenly.
pub(super) fn segment_rect(n: usize, i: usize, y: f32) -> (f32, f32, f32, f32) {
    let n = n.max(1) as f32;
    let w = (CONTENT_R - MARGIN - SEG_GAP * (n - 1.0)) / n;
    let x = MARGIN + (w + SEG_GAP) * i as f32;
    (x, y + SEG_DY, x + w, y + ROW_H)
}

/// Which segment, if any, is under a point on the page `s` shows. Walks the
/// same layout the painter walks.
pub(super) fn segment_at(s: &SettingsState, x: f32, y: f32) -> Option<(Field, usize)> {
    layout(s.page, &s.draft).into_iter().find_map(|(b, top)| {
        let Block::Row(f) = b else { return None };
        let n = f.options(&s.choices).len();
        (0..n).find_map(|i| hit(segment_rect(n, i, top), x, y).then_some((f, i)))
    })
}

impl TuningWindow {
    /// The config on disk, pushed by the pump. Seeds the settings pages
    /// unless a change there is still waiting to be saved.
    pub fn set_config(&self, cfg: &Config) {
        if self.settings.borrow_mut().follow(cfg) && self.is_visible() {
            self.invalidate();
        }
    }

    /// What Windows reports: cameras, speakers and monitors to choose from.
    pub fn set_choices(&self, choices: Choices) {
        self.settings.borrow_mut().choices = choices;
        self.invalidate();
    }

    /// A settings change to save, if one is waiting. Drained by the pump.
    pub fn take_settings(&self) -> Option<Config> {
        let mut s = self.settings.borrow_mut();
        if !std::mem::replace(&mut s.dirty, false) {
            return None;
        }
        Some(s.draft.clone())
    }

    /// Show why a save was refused, or clear the message (`None`).
    pub fn set_save_error(&self, error: Option<String>) {
        self.settings.borrow_mut().error = error;
        self.invalidate();
    }

    pub(super) fn page(&self) -> Page {
        self.settings.borrow().page
    }

    fn go(&self, page: Page) {
        // The preview holds VISOR still; it must not keep doing so behind a
        // page that does not show it.
        if page != Page::Instrument && self.preview_on.get() {
            self.pending_preview.set(Some(false));
        }
        self.settings.borrow_mut().page = page;
        self.invalidate();
    }

    /// Route a click to the footer or a settings page. Returns whether it was
    /// handled; other clicks on the instrument are left to its controls.
    pub(super) fn settings_click(&self, x: f32, y: f32) -> bool {
        let page = self.page();
        if hit(FOOT_RIGHT, x, y) {
            if let Some(next) = page.next() {
                self.go(next);
            }
            return true;
        }
        if page == Page::Instrument {
            if hit(FOOT_LEFT, x, y) {
                let paused = self.status.borrow().state == State::Paused;
                self.pending_pause.set(Some(!paused));
                return true;
            }
            return false;
        }
        if hit(FOOT_LEFT, x, y) {
            self.go(page.back());
            return true;
        }
        let address = {
            let s = self.settings.borrow();
            layout(page, &s.draft).into_iter().find_map(|(block, top)| {
                let bounds = speaker_address_rect(top);
                (block == Block::SpeakerAddress && hit(bounds, x, y))
                    .then(|| (bounds, s.draft.speaker_standby.mu_so_address.clone()))
            })
        };
        if let Some((bounds, address)) = address {
            self.open_text_editor(EditTarget::SpeakerAddress, bounds, address.trim());
            return true;
        }
        let at = segment_at(&self.settings.borrow(), x, y);
        if let Some((field, i)) = at {
            self.settings.borrow_mut().choose(field, i);
            self.invalidate();
        }
        true
    }

    /// The footer: a full-bleed hairline and two ghost buttons, plus on a
    /// settings page a caption saying where you are and that clicks save.
    ///
    /// # Safety
    /// Must be called inside a draw pass on `r.target`.
    pub(super) unsafe fn draw_footer(&self, r: &Renderer, p: &Palette) {
        let page = self.page();
        let s = self.settings.borrow();
        // SAFETY: the caller guarantees a live draw pass.
        unsafe {
            if let Ok(b) = r.target.CreateSolidColorBrush(&colour(p.hair), None) {
                r.target.FillRectangle(
                    &rect(0.0, FOOTER_HAIRLINE, WIN_W, FOOTER_HAIRLINE + 1.0),
                    &b,
                );
            }
            let left = match page {
                Page::Instrument if self.status.borrow().state == State::Paused => "Resume",
                Page::Instrument => "Pause",
                _ => "\u{2190} Back",
            };
            ghost(r, left, FOOT_LEFT, p.t1);
            let right = match page {
                Page::Instrument => Some("Settings \u{2192}"),
                _ => page.next().map(|_| "More \u{2192}"),
            };
            if let Some(label) = right {
                ghost(r, label, FOOT_RIGHT, p.t1);
            }
            if page == Page::Instrument && s.error.is_none() {
                return;
            }
            // One line sits level with the buttons; a refusal may need two.
            let (line, c, top) = match &s.error {
                Some(e) => (format!("Not saved: {e}"), p.warn_text, 663.0),
                None => (
                    format!("{} \u{00B7} saves as you click", page.title()),
                    p.t3,
                    669.0,
                ),
            };
            let right_edge = if right.is_some() {
                FOOT_RIGHT.0 - 6.0
            } else {
                CONTENT_R
            };
            text_at(
                r,
                &line,
                &r.fonts.micro,
                rect(FOOT_LEFT.2 + 6.0, top, right_edge, 692.0),
                c,
            );
        }
    }

    /// # Safety
    /// Must be called inside a draw pass on `r.target`.
    pub(super) unsafe fn draw_settings(&self, r: &Renderer, p: &Palette) {
        let s = self.settings.borrow();
        // SAFETY: the caller guarantees a live draw pass.
        unsafe {
            if let Ok(b) = r.target.CreateSolidColorBrush(&colour(p.hair), None) {
                r.target.FillRectangle(&rect(0.0, 39.0, WIN_W, 40.0), &b);
            }
            text_at(
                r,
                s.page.title(),
                &r.fonts.caption,
                rect(MARGIN, 13.0, CONTENT_R, 32.0),
                p.t2,
            );
            for (b, top) in layout(s.page, &s.draft) {
                match b {
                    Block::Section(h) => text_at(
                        r,
                        h,
                        &r.fonts.section,
                        rect(MARGIN, top, CONTENT_R, top + SECTION_H),
                        p.t3,
                    ),
                    Block::Row(f) => draw_row(r, p, f, top, &s.draft, &s.choices),
                    Block::SpeakerAddress => draw_speaker_address(r, p, top, &s.draft),
                }
            }
        }
    }
}

unsafe fn draw_speaker_address(r: &Renderer, p: &Palette, top: f32, cfg: &Config) {
    let bounds = speaker_address_rect(top);
    let address = cfg.speaker_standby.mu_so_address.trim();
    let label = if address.is_empty() {
        "Set IP address"
    } else {
        address
    };
    // The field sits beside its label so all sound controls fit above the footer.
    unsafe {
        text_at(
            r,
            "Speaker IP address",
            &r.fonts.body,
            rect(MARGIN, top - 1.0, bounds.0 - 6.0, top + 16.0),
            p.t1,
        );
        text_at(
            r,
            "Tries standby if supported. Clear to disable.",
            &r.fonts.micro,
            rect(
                MARGIN,
                top + 18.0,
                bounds.0 - 6.0,
                top + SPEAKER_ADDRESS_H + 1.0,
            ),
            p.t3,
        );
        outline(r, bounds, p.hair, Some(p.well));
        centred(r, label, &r.fonts.body, bounds, p.t1);
    }
}

/// One C6 Choice row: label, caption, segments. Unselected segments are `well`
/// with `t2` Body; the lit one is `strong` with a `hair` outline and `t1` Body
/// strong, so selection survives high contrast. No chroma: none of these is a
/// measurement.
///
/// # Safety
/// Must be called inside a draw pass on `r.target`.
unsafe fn draw_row(r: &Renderer, p: &Palette, f: Field, top: f32, cfg: &Config, ch: &Choices) {
    let options = f.options(ch);
    let lit = f.selected(cfg, ch);
    // SAFETY: the caller guarantees a live draw pass.
    unsafe {
        text_at(
            r,
            f.label(),
            &r.fonts.body,
            rect(MARGIN, top - 1.0, CONTENT_R, top + 16.0),
            p.t1,
        );
        let _ = r.fonts.micro.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        text_at(
            r,
            &f.caption(cfg, ch),
            &r.fonts.micro,
            rect(
                MARGIN,
                top + CAPTION_DY + 1.0,
                CONTENT_R,
                top + SEG_DY - 2.0,
            ),
            p.t3,
        );
        let _ = r.fonts.micro.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
        for (i, label) in options.iter().enumerate() {
            let b = segment_rect(options.len(), i, top);
            if lit == Some(i) {
                outline(r, b, p.hair, Some(p.strong));
                centred(r, label, &r.fonts.body_strong, b, p.t1);
            } else {
                outline(r, b, p.well, Some(p.well));
                centred(r, label, &r.fonts.body, b, p.t2);
            }
        }
    }
}
