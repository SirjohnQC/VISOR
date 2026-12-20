use std::time::Duration;
use visor::config::Config;

#[test]
fn speaker_standby_is_opt_in_and_the_quiet_period_is_configurable() {
    let old: Config = toml::from_str("").unwrap();
    assert_eq!(old.speaker_standby.effective(), None);

    let cfg: Config = toml::from_str(
        "[speaker_standby]\nmu_so_address = '192.168.1.42'\nquiet_period = '2m 30s'",
    )
    .unwrap();
    assert!(cfg.validate().is_ok());
    assert_eq!(cfg.speaker_standby.quiet_period, Duration::from_secs(150));
    assert!(cfg.speaker_standby.effective().is_some());
    let saved = toml::to_string_pretty(&cfg).unwrap();
    assert_eq!(toml::from_str::<Config>(&saved).unwrap(), cfg);
}

#[test]
fn speaker_standby_rejects_an_invalid_address_or_a_zero_quiet_period() {
    for table in [
        "mu_so_address = 'not an IP address'",
        "mu_so_address = '192.168.1.42'\nquiet_period = '0s'",
    ] {
        let cfg: Config = toml::from_str(&format!("[speaker_standby]\n{table}")).unwrap();
        assert!(cfg.validate().is_err());
    }
}
