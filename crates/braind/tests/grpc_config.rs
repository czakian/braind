//! T1 (plan/braind-next item 5): `[grpc]` config staging. An OLD config
//! (no `[grpc]` section) still loads — binary before config keys — and
//! gRPC enablement is explicit/auto, never silently ignored in a build
//! without the feature. Both listeners' RESOLVED addresses must be
//! loopback in v1.

use braind::config::{validate_loopback, Config};

fn load(toml_text: Option<&str>) -> Result<Config, String> {
    let home = tempfile::tempdir().unwrap();
    if let Some(t) = toml_text {
        std::fs::write(home.path().join("config.toml"), t).unwrap();
    }
    Config::load(home.path())
}

#[test]
fn old_config_without_grpc_section_still_loads() {
    let c = load(Some("[daemon]\nport = 27246\n")).unwrap();
    assert_eq!(c.grpc.enabled, None);
    assert_eq!(c.grpc.bind, "127.0.0.1");
    assert_eq!(c.grpc.port, 27247);
    assert!(c.grpc.frame_budget_bytes >= 1024);
    let c = load(None).unwrap();
    assert_eq!(c.grpc.enabled, None);
}

#[test]
fn grpc_section_parses_and_unknown_keys_refuse() {
    let c = load(Some(
        "[grpc]\nenabled = false\nbind = \"127.0.0.1\"\nport = 50051\nframe_budget_bytes = 4096\n",
    ))
    .unwrap();
    assert_eq!(c.grpc.enabled, Some(false));
    assert_eq!(c.grpc.port, 50051);
    assert_eq!(c.grpc.frame_budget_bytes, 4096);
    let err = load(Some("[grpc]\nbudjet = 1\n")).unwrap_err();
    assert!(err.contains("budjet") || err.contains("unknown"), "{err}");
}

#[test]
fn grpc_enablement_never_silently_ignores_a_build_without_the_feature() {
    let c = load(None).unwrap();
    assert_eq!(c.grpc_enabled(true), Ok(true));
    assert_eq!(c.grpc_enabled(false), Ok(false));
    let c = load(Some("[grpc]\nenabled = true\n")).unwrap();
    assert_eq!(c.grpc_enabled(true), Ok(true));
    let err = c.grpc_enabled(false).unwrap_err();
    assert!(err.contains("grpc"), "{err}");
    let c = load(Some("[grpc]\nenabled = false\n")).unwrap();
    assert_eq!(c.grpc_enabled(true), Ok(false));
    assert_eq!(c.grpc_enabled(false), Ok(false));
}

#[test]
fn zero_frame_budget_refuses() {
    let c = load(Some("[grpc]\nframe_budget_bytes = 0\n")).unwrap();
    let err = c.grpc.validate().unwrap_err();
    assert!(err.contains("frame_budget_bytes"), "{err}");
}

#[test]
fn loopback_validation_is_on_resolved_addresses() {
    assert!(validate_loopback("127.0.0.1", 27247).is_ok());
    assert!(validate_loopback("::1", 27247).is_ok());
    assert!(validate_loopback("localhost", 27247).is_ok());
    for bad in ["0.0.0.0", "::", "203.0.113.10"] {
        let err = validate_loopback(bad, 27247).unwrap_err();
        assert!(err.contains("loopback"), "{bad}: {err}");
    }
}
