use super::{DdcCapability, Resolver, Target, broadcast_allowed, ddc, monitors, overlay};
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Default)]
pub(super) struct PendingBrightness {
    saved: BTreeMap<String, u32>,
    unknown_device: bool,
    attached_without_handle: bool,
}

impl PendingBrightness {
    fn remember(&mut self, id: Option<&str>, saved: u32) {
        if let Some(id) = id {
            self.saved.insert(id.to_owned(), saved);
        } else {
            // A later `DISPLAY1` could be a different physical monitor.
            self.unknown_device = true;
        }
    }

    fn update_attached<'a>(
        &mut self,
        mut ids: impl Iterator<Item = &'a String>,
        unidentified: bool,
    ) {
        self.attached_without_handle =
            (unidentified && !self.saved.is_empty()) || ids.any(|id| self.saved.contains_key(id));
    }

    pub(super) fn blocks_standby(&self) -> bool {
        self.unknown_device || self.attached_without_handle
    }
}

impl Resolver {
    /// Keep a pending restore tied to the physical monitor across a handle change.
    pub fn rescan(&mut self) {
        if self.in_power_change(Instant::now()) {
            if self.powered_off.is_some() {
                self.restore();
            }
            self.defer_rescan();
            return;
        }
        self.restore();
        for target in &self.targets {
            if let Some(ddc) = target.ddc.as_ref()
                && ddc.brightness_restore_pending()
                && let Some(saved) = ddc.saved_brightness()
            {
                self.pending_brightness
                    .remember(target.id.as_deref(), saved);
            }
        }

        let all = monitors::enumerate();
        self.attached = all.len();
        let ids: BTreeMap<_, _> = all
            .iter()
            .filter_map(|monitor| {
                monitors::interface_name(&monitor.description)
                    .map(|id| (monitor.description.clone(), id))
            })
            .collect();
        let chosen = monitors::select(all, &self.configured);
        self.targets = chosen
            .into_iter()
            .map(|monitor| {
                let id = ids.get(&monitor.description).cloned();
                let pending = id
                    .as_ref()
                    .and_then(|id| self.pending_brightness.saved.get(id).copied());
                let ddc = if id.is_none()
                    && (self.pending_brightness.unknown_device
                        || !self.pending_brightness.saved.is_empty())
                {
                    None
                } else {
                    let ddc = ddc::DdcMonitor::open_with_saved_brightness(monitor.handle, pending);
                    self.last_brightness_io = Some(Instant::now());
                    ddc
                };
                if ddc.is_some()
                    && pending.is_some()
                    && let Some(id) = id.as_ref()
                {
                    self.pending_brightness.saved.remove(id);
                }
                let cap = DdcCapability {
                    brightness_confirmed: ddc
                        .as_ref()
                        .is_some_and(|d| d.saved_brightness().is_some()),
                    power: ddc.is_some(),
                };
                Target {
                    description: monitor.description,
                    id,
                    ddc,
                    cap,
                }
            })
            .collect();
        self.pending_brightness
            .update_attached(ids.values(), ids.len() < self.attached);
        let confirmed = self.restore_brightness();
        self.note_restore(confirmed, Instant::now());
        self.overlay = overlay::OverlayControl::for_targets(&self.configured);
        for target in &self.targets {
            tracing::info!(
                monitor = %target.description,
                ddc = target.ddc.is_some(),
                brightness = target.cap.brightness_confirmed,
                "display target"
            );
        }
        tracing::info!(
            targets = self.targets.len(),
            attached = self.attached,
            broadcast_ok = broadcast_allowed(&self.strategy, self.monitor_count()),
            "display targets rescanned"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_brightness_does_not_block_other_monitors_after_disconnect() {
        let mut pending = PendingBrightness::default();
        let g7 = String::from("original interface");
        let other = String::from("other interface");
        pending.remember(Some(&g7), 78);
        pending.update_attached(std::iter::once(&other), false);
        assert!(!pending.blocks_standby());

        pending.update_attached(std::iter::once(&other), true);
        assert!(pending.blocks_standby());
        pending.update_attached([&g7, &other].into_iter(), false);
        assert!(pending.blocks_standby());
        assert_eq!(pending.saved.remove(&g7), Some(78));
        pending.update_attached(std::iter::once(&g7), false);
        assert!(!pending.blocks_standby());
    }

    #[test]
    fn an_unidentified_pending_monitor_keeps_standby_disabled() {
        let mut pending = PendingBrightness::default();
        pending.remember(None, 78);
        pending.update_attached(std::iter::empty(), false);
        assert!(pending.blocks_standby());
    }
}
