//! Pointer input on the tuning window: clicks, handle hit-testing and drags.

use super::*;

impl TuningWindow {
    /// Which handle, if any, is under this point.
    ///
    /// Ordered deliberately: the rail markers are tested before the track they
    /// sit on, so grabbing a handle never registers as a click on the bar
    /// underneath it.
    pub(super) fn hit_handle(&self, x: f32, y: f32) -> Option<Grab> {
        let e = self.edits.get();

        // The gauge threshold: a wide band, because the grip is only 10px
        // tall and the design asks for a 44px target.
        let (gt, gb) = self.gauge_extent.get();
        let ty = gauge_axis(gt, gb, self.person_mode()).pixel_of(self.threshold_now());
        if (350.0..=400.0).contains(&x) && (y - ty).abs() <= 14.0 {
            return Some(Grab::Threshold);
        }

        if let Some(rail) = self.rail_at(x, y) {
            return Some(Grab::PersonRail(rail));
        }

        if (RAIL_TOP..=RAIL_BOTTOM).contains(&y) {
            let a = rail_axis();
            let mut best: Option<(f32, Grab)> = None;
            for (value, which) in [
                (e.idle_grace, Grab::IdleGrace),
                (e.idle_grace + e.dim_after, Grab::DimAfter),
                (e.idle_grace + e.away_after, Grab::AwayAfter),
                (e.idle_grace + e.deep_after, Grab::DeepAfter),
            ] {
                let d = (a.pixel_of(value) - x).abs();
                if d <= 11.0 && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, which));
                }
            }
            if let Some((_, which)) = best {
                return Some(which);
            }
        }

        if (68.0..=336.0).contains(&x) && (542.0..=570.0).contains(&y) {
            return Some(Grab::DimLevel);
        }
        None
    }

    /// Move whatever is held to follow the pointer.
    pub(super) fn drag_to(&self, x: f32, y: f32) {
        let Some(grab) = self.grab.get() else { return };
        let mut e = self.edits.get();
        let a = rail_axis();

        match grab {
            Grab::Threshold => {
                // Hundredths, the unit the numeral shows. `set_threshold`
                // clamps to what the gauge can show: below 0.02 is noise for a
                // face, below 0.05 a person is across the room.
                let (gt, gb) = self.gauge_extent.get();
                let v = gauge_axis(gt, gb, self.person_mode()).value_at(y);
                self.set_threshold((v * 100.0).round() / 100.0);
                e = self.edits.get();
            }
            Grab::PersonRail(rail) => rail.set(&mut e, rail.value_at(x)),
            Grab::DimLevel => {
                let v = dim_axis().value_at(x).round().clamp(1.0, 99.0);
                // 5% stops, because nobody wants to hunt for 37%.
                e.dim_level = ((v / 5.0).round() * 5.0).clamp(1.0, 99.0) as u8;
            }
            Grab::IdleGrace => {
                // Markers 2-4 are stored RELATIVE to this one, so moving it
                // slides the whole sequence rigidly. That falls out of the
                // representation rather than needing to be arranged.
                e.idle_grace = snap(a.value_at(x), &TIME_SNAPS, &a, 7.0).clamp(5.0, 3600.0);
            }
            Grab::DimAfter | Grab::AwayAfter | Grab::DeepAfter => {
                let absolute = snap(a.value_at(x), &TIME_SNAPS, &a, 7.0);
                let rel = (absolute - e.idle_grace).max(1.0);
                match grab {
                    Grab::DimAfter => {
                        e.dim_after = clamp_below(rel, e.away_after, LADDER_GAP).max(1.0)
                    }
                    Grab::AwayAfter => {
                        e.away_after = clamp_above(rel, e.dim_after, LADDER_GAP);
                        e.away_after = clamp_below(e.away_after, e.deep_after, LADDER_GAP);
                    }
                    _ => e.deep_after = clamp_above(rel, e.away_after, LADDER_GAP),
                }
            }
        }
        self.edits.set(e);
        self.invalidate();
    }

    fn begin_drag(&self, grab: Grab) {
        self.grab.set(Some(grab));
        // SAFETY: capture is released on WM_LBUTTONUP; `self.hwnd` is live.
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    pub(super) fn end_drag(&self) {
        if self.grab.take().is_some() {
            self.dirty.set(true);
            // A new line deserves a fresh verdict: the old confirmation was
            // about a threshold that no longer exists.
            self.envelope.borrow_mut().clear();
            self.confirmation
                .borrow_mut()
                .restart(std::time::Instant::now());
            // SAFETY: paired with the SetCapture in `begin_drag`.
            unsafe {
                let _ = ReleaseCapture();
            }
            self.invalidate();
        }
    }

    pub(super) fn on_click(&self, x: f32, y: f32) {
        if self.settings_click(x, y) {
            return;
        }
        // "Use 0.11": an edit like a drag release, saved by the pump.
        if hit(self.use_btn(), x, y) {
            let (signal, _, low) = self.signal();
            let edge = self
                .frame
                .borrow()
                .as_ref()
                .is_some_and(|f| counts_by_edge(f, self.person_mode(), &self.desk_rule()));
            if let (false, Some(v)) = (edge, use_value(signal, low)) {
                self.set_threshold(v);
                self.dirty.set(true);
                self.envelope.borrow_mut().clear();
                self.confirmation
                    .borrow_mut()
                    .restart(std::time::Instant::now());
                self.invalidate();
            }
            return;
        }
        if hit(self.preview_btn(), x, y) {
            self.pending_preview.set(Some(!self.preview_on.get()));
            return;
        }
        if let Some(g) = self.hit_handle(x, y) {
            self.begin_drag(g);
            // A click on a person rail's track puts the handle there.
            if matches!(g, Grab::PersonRail(_)) {
                self.drag_to(x, y);
            }
        }
    }
}
