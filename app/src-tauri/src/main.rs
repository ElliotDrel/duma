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
    use tauri_plugin_updater::UpdaterExt;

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
        .target("darwin-aarch64")
        .build()
        .unwrap();
    let mut manifest = json!({"platforms":{"darwin-aarch64":{
        "url":"https://example.invalid/Duma.app.tar.gz",
        "signature":"invalid signature"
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
    manifest["version"] = json!("1.2.3");
    let update = feed.restore_update(manifest).unwrap().unwrap();
    assert!(
        update.verify(b"damaged package").is_err(),
        "invalid signature"
    );
}
