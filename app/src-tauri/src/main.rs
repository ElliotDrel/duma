// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> tauri::Result<()> {
    duma_app::run()
}

// On Windows only the binary test target includes Tauri's Common Controls
// manifest. Its mock runtime loads menu code even without a real window.
#[test]
fn updater_rejects_missing_versions_rollbacks_and_damaged_packages_offline() {
    use serde_json::{Value, json};
    use tauri::test::{mock_builder, mock_context, noop_assets};
    use tauri_plugin_updater::{Error, UpdaterExt};

    // Public test vector from tauri-plugin-updater 2.14.1 (updater.rs, offline_tests).
    // Only this mock trusts its public key for the four bytes "test" at version 2.0.0.
    const KEY: &str = concat!(
        "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEE0OUVGNDc0NkZBNkU2RDcKUldU",
        "WDVxWnZkUFNlcERHV2cyYno4bjZBclFuQk13Z1FLMWdlVm9zb3JjYkx6Y3VuRCtLSitjWWU=",
    );
    const SIGNATURE: &str = concat!(
        "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUWDVxWnZk",
        "UFNlcFBGMnpzanZQL0wvVFF0QkxSbldSdmFxKzRvbUsxVUV1Z3RRcC9VU3JHaUkxdjc2MnNEeTNpZDNh",
        "b3I3YlJDOUVUeWVvdDZsTUhIcldvWjVoalVNMVFjPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDox",
        "NzkxNjQ5MDUxCWZpbGU6cGF5bG9hZAl2ZXJzaW9uOjIuMC4wCkREcTJDTE9FbDVjUW1DMmVKUkhsblpQ",
        "VlZpT1pzdTFDanBQS1FvZWk0QS9YQmZrRHFHTzBCK1FNcmNySGdFUTVxVjNtbmU3NXRkRldoSnBxVVho",
        "OUFBPT0=",
    );

    let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let plugin = &config["plugins"]["updater"];
    assert_eq!(plugin["requireSignedVersion"], true);
    assert_eq!(
        plugin["endpoints"],
        json!(["https://github.com/ElliotDrel/duma/releases/latest/download/latest.json"])
    );
    let mut context = mock_context(noop_assets());
    context
        .config_mut()
        .plugins
        .0
        .insert("updater".into(), plugin.clone());
    let app = mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(context)
        .unwrap();
    let feed = app
        .updater_builder()
        .pubkey(KEY)
        .target("darwin-aarch64")
        .build()
        .unwrap();
    let mut manifest = json!({"platforms":{"darwin-aarch64":{
        "url":"https://example.invalid/Duma.app.tar.gz",
        "signature":SIGNATURE
    }}});
    assert!(
        feed.restore_update(manifest.clone()).is_err(),
        "missing version"
    );
    manifest["version"] = json!("0.0.1");
    assert!(
        feed.restore_update(manifest.clone()).unwrap().is_none(),
        "rollback"
    );
    manifest["version"] = json!("2.0.0");
    let update = feed.restore_update(manifest.clone()).unwrap().unwrap();
    update.verify(b"test").unwrap();
    assert!(
        matches!(update.verify(b"tesT"), Err(Error::Minisign(_))),
        "modified bytes"
    );
    manifest["version"] = json!("2.0.1");
    let mismatched = feed.restore_update(manifest).unwrap().unwrap();
    assert!(
        matches!(
            mismatched.verify(b"test"),
            Err(Error::SignedVersionMismatch { .. })
        ),
        "same bytes, different announced version"
    );
}
