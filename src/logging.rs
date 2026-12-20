use crate::error::{Result, VisorError};
use std::path::PathBuf;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{
    EnvFilter, Registry, layer::SubscriberExt, reload, util::SubscriberInitExt,
};

pub struct LogControl(reload::Handle<EnvFilter, Registry>);

impl LogControl {
    pub fn set_level(&self, level: &str) {
        if let Err(error) = self.0.reload(filter(level)) {
            tracing::warn!(%error, "could not change logging level");
        }
        crate::sense::idle::wake_input::set_level(level);
    }
}

pub(crate) fn high(level: &str) -> bool {
    matches!(
        level.trim().to_ascii_lowercase().as_str(),
        "debug" | "trace" | "high"
    )
}

fn filter(level: &str) -> EnvFilter {
    let level = level.trim();
    let level = if level.eq_ignore_ascii_case("high") {
        "debug"
    } else {
        level
    };
    EnvFilter::try_new(level).unwrap_or_else(|_| EnvFilter::new("info"))
}

/// Logs to `visor.log` beside the config (`app::paths`), rotated daily.
/// The returned guard must be kept alive for the process lifetime.
pub fn init(level: &str) -> Result<(WorkerGuard, LogControl)> {
    let dir: PathBuf = crate::config::Config::default_path()
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .to_path_buf();
    std::fs::create_dir_all(&dir).map_err(|source| VisorError::Io {
        path: dir.clone(),
        source,
    })?;

    let appender = tracing_appender::rolling::daily(&dir, "visor.log");
    let (writer, guard) = tracing_appender::non_blocking(appender);

    let (filter, handle) = reload::Layer::new(filter(level));
    tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(false),
        )
        .init();

    crate::sense::idle::wake_input::set_level(level);
    Ok((guard, LogControl(handle)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_detail_can_change_while_the_subscriber_is_running() {
        let normal = crate::config::Config::default().log.level;
        assert_eq!(normal, "info");
        assert!(!high(&normal));
        assert!(high("debug"));
        let (layer, handle) = reload::Layer::new(filter(&normal));
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            let log = LogControl(handle);
            assert!(!tracing::enabled!(tracing::Level::DEBUG));
            log.set_level("debug");
            assert!(tracing::enabled!(tracing::Level::DEBUG));
            log.set_level("warn");
            assert!(!tracing::enabled!(tracing::Level::INFO));
        });
    }
}
