use super::*;

#[test]
fn default_verbosity_is_low() {
    assert_eq!(DEFAULT_VERBOSITY, LogVerbosity::Low);
    assert_eq!(LogVerbosity::default(), LogVerbosity::Low);
    assert_eq!(LogVerbosity::Low.as_str(), "low");
}

#[test]
fn four_verbosities_map_to_expected_level_filters() {
    assert_eq!(LogVerbosity::Off.level_filter(), log::LevelFilter::Off);
    assert_eq!(LogVerbosity::Low.level_filter(), log::LevelFilter::Warn);
    assert_eq!(LogVerbosity::Medium.level_filter(), log::LevelFilter::Info);
    assert_eq!(LogVerbosity::High.level_filter(), log::LevelFilter::Debug);
}

#[test]
fn off_policy_disables_every_output_channel() {
    let policy = LogVerbosity::Off.policy();
    assert!(!policy.file_enabled);
    assert!(!policy.stderr_tee);
    assert!(!policy.host_sink);
    assert!(!policy.probes);
    assert!(!policy.frontend_accept.error);
    assert!(!policy.frontend_accept.warn);
    assert!(!policy.frontend_accept.info);
    assert!(!policy.frontend_accept.debug);
    assert_eq!(policy.max_file_bytes, 0);
    assert_eq!(policy.max_files, 0);
}

#[test]
fn frontend_accept_follows_the_four_level_matrix() {
    assert!(LogVerbosity::Low.policy().frontend_accept.error);
    assert!(!LogVerbosity::Low.policy().frontend_accept.warn);
    assert!(LogVerbosity::Medium.policy().frontend_accept.warn);
    assert!(!LogVerbosity::Medium.policy().frontend_accept.debug);
    assert!(LogVerbosity::High.policy().frontend_accept.debug);
    assert!(LogVerbosity::High.policy().probes);
    assert!(!LogVerbosity::Medium.policy().probes);
}

#[test]
fn legacy_env_log_maps_to_the_same_verbosity() {
    assert_eq!(legacy_env_verbosity("off"), Some(LogVerbosity::Off));
    assert_eq!(legacy_env_verbosity("error"), Some(LogVerbosity::Low));
    assert_eq!(legacy_env_verbosity("WARN"), Some(LogVerbosity::Low));
    assert_eq!(legacy_env_verbosity("info"), Some(LogVerbosity::Medium));
    assert_eq!(legacy_env_verbosity("debug"), Some(LogVerbosity::High));
    assert_eq!(legacy_env_verbosity("trace"), Some(LogVerbosity::High));
    assert_eq!(legacy_env_verbosity("nonsense"), None);
}

#[test]
fn priority_cli_beats_env_beats_persisted_beats_default() {
    assert_eq!(
        resolve_initial(None, None, None, None),
        (LogVerbosity::Low, PolicySource::Default)
    );
    assert_eq!(
        resolve_initial(None, None, None, Some(LogVerbosity::High)),
        (LogVerbosity::High, PolicySource::Persisted)
    );
    assert_eq!(
        resolve_initial(None, None, Some("info"), Some(LogVerbosity::Off)),
        (LogVerbosity::Medium, PolicySource::EnvLegacy)
    );
    assert_eq!(
        resolve_initial(None, Some("off"), Some("debug"), Some(LogVerbosity::High)),
        (LogVerbosity::Off, PolicySource::Env)
    );
    assert_eq!(
        resolve_initial(
            Some(LogVerbosity::High),
            Some("off"),
            Some("info"),
            Some(LogVerbosity::Off)
        ),
        (LogVerbosity::High, PolicySource::Cli)
    );
}

#[test]
fn invalid_persisted_value_falls_back_to_low() {
    assert_eq!(LogVerbosity::parse("loud"), None);
    assert_eq!(LogVerbosity::parse("  HIGH "), Some(LogVerbosity::High));
    assert_eq!(LogVerbosity::parse(""), None);
    // Invalid values become Low in log_settings::load_or_default; see that module's tests.
    assert_eq!(resolve_initial(None, None, None, None).0, LogVerbosity::Low);
}

#[test]
fn the_cli_flag_is_parsed_in_both_forms() {
    let equals = vec!["HiFiShifter".to_owned(), "--log-verbosity=high".to_owned()];
    let separate = vec![
        "HiFiShifter".to_owned(),
        "--log-verbosity".to_owned(),
        "off".to_owned(),
    ];
    assert_eq!(cli_verbosity(&equals), Some(LogVerbosity::High));
    assert_eq!(cli_verbosity(&separate), Some(LogVerbosity::Off));
    assert_eq!(cli_verbosity(&[]), None);
}

#[test]
fn apply_records_a_change_and_switches_the_log_level() {
    // Pure state only; does not touch process-wide log::set_max_level (parallel tests clash).
    reset_for_tests();
    set_current(LogVerbosity::Off, PolicySource::Persisted);
    assert_eq!(current(), LogVerbosity::Off);
    assert_eq!(source(), PolicySource::Persisted);
    set_current(LogVerbosity::High, PolicySource::Persisted);
    let changes = change_log();
    let last = changes.last().expect("a change was recorded");
    assert_eq!(last.from, LogVerbosity::Off);
    assert_eq!(last.to, LogVerbosity::High);
    assert_eq!(current(), LogVerbosity::High);
    reset_for_tests();
}

#[test]
fn an_explicit_override_disables_the_menu_options() {
    assert!(PolicySource::Cli.overrides_ui());
    assert!(PolicySource::Env.overrides_ui());
    assert!(PolicySource::EnvLegacy.overrides_ui());
    assert!(!PolicySource::Persisted.overrides_ui());
    assert!(!PolicySource::Default.overrides_ui());
}

#[test]
fn health_flags_are_reported_instead_of_swallowed() {
    reset_for_tests();
    assert!(logging_healthy());
    mark_host_logger_owned();
    assert!(host_logger_owned());
    assert!(!logging_healthy());
    assert!(last_error().unwrap_or_default().contains("global logger"));
    reset_for_tests();
}
