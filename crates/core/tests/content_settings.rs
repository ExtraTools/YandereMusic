use yamusic_core::config::Config;

#[test]
fn explicit_tracks_are_allowed_on_first_launch_and_for_older_profiles() {
    assert!(Config::default().allow_explicit);
    for json in ["{}", r#"{"theme":"dark","volume":0.5}"#] {
        let config: Config = serde_json::from_str(json).unwrap();
        assert!(config.allow_explicit);
    }
}

#[test]
fn explicit_track_preference_survives_reload() {
    for allowed in [false, true] {
        let config: Config =
            serde_json::from_value(serde_json::json!({"allow_explicit": allowed})).unwrap();
        let saved = serde_json::to_string(&config).unwrap();
        let restored: Config = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.allow_explicit, allowed);
    }
}

#[test]
fn fps_is_optional_and_preserves_a_limit_above_the_current_monitor() {
    use yamusic_core::config::display;
    let mut cfg: Config = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
    assert!(!cfg.limit_fps);
    assert_eq!(cfg.target_fps, 30);
    cfg.limit_fps = true;
    cfg.target_fps = 120;
    assert_eq!(display::limit(cfg.limit_fps, cfg.target_fps, 60), 60);
    let restored: Config = serde_json::from_slice(&serde_json::to_vec(&cfg).unwrap()).unwrap();
    assert_eq!(display::limit(restored.limit_fps, restored.target_fps, 144), 120);
}


#[test]
fn preload_preferences_preserve_the_old_defaults_and_remain_independent() {
    let mut profile: Config = serde_json::from_str("{}").unwrap();
    assert!(profile.preload());
    profile.power_saving = true;
    assert!(!profile.preload());
    profile.save_allow_prefetch = true;
    profile.preload_tracks = false;
    let mut restored: Config = serde_json::from_slice(&serde_json::to_vec(&profile).unwrap()).unwrap();
    assert!(restored.preload());
    restored.power_saving = false;
    assert!(!restored.preload());
}
