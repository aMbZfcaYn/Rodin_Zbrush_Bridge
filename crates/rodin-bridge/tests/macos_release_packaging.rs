use std::fs;
use std::path::{Path, PathBuf};

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root exists")
}

fn read(relative_path: &str) -> String {
    fs::read_to_string(repository_root().join(relative_path))
        .unwrap_or_else(|error| panic!("failed to read {relative_path}: {error}"))
}

#[test]
fn notarized_package_enforces_release_signing_and_verification() {
    let script = read("packaging/macos/build-notarized-package.sh");

    for required in [
        "lipo \"$sidecar\" -verify_arch arm64 x86_64",
        "--options runtime --timestamp",
        "Authority=Developer ID Application:",
        "notarytool submit",
        "--wait --output-format json",
        "stapler staple",
        "stapler validate",
        "spctl --assess --type execute",
        "notarization=accepted",
        "stapled=true",
        "installer=pending",
        "release_ready=false",
    ] {
        assert!(
            script.contains(required),
            "missing release check: {required}"
        );
    }

    assert!(!script.contains("codesign --force --sign -"));
    assert!(!script.contains("--timestamp=none"));
}

#[test]
fn notarization_workflow_is_manual_and_uses_only_secret_credentials() {
    let workflow = read(".github/workflows/macos-notarized.yml");

    assert!(workflow.contains("workflow_dispatch:"));
    assert!(!workflow.contains("pull_request:"));
    assert!(!workflow.contains("push:"));
    for secret in [
        "secrets.APPLE_DEVELOPER_ID_APPLICATION_P12_BASE64",
        "secrets.APPLE_DEVELOPER_ID_APPLICATION_P12_PASSWORD",
        "secrets.APPLE_ID",
        "secrets.APPLE_APP_SPECIFIC_PASSWORD",
        "secrets.APPLE_TEAM_ID",
    ] {
        assert!(workflow.contains(secret), "missing GitHub secret: {secret}");
    }
    assert!(workflow.contains("security delete-keychain"));
    assert!(workflow.contains("Remove temporary signing keychain"));
    assert!(workflow.contains("RodinBridge-macOS-notarized-rc.zip"));
}

#[test]
fn both_package_types_record_the_verified_bundle_identifier_adapter() {
    let dev = read("packaging/macos/build-dev-package.sh");
    let release_candidate = read("packaging/macos/build-notarized-package.sh");
    let launch = "launch=open -n -b com.rodin.zbrush.bridge.sidecar --args";

    assert!(dev.contains(launch));
    assert!(release_candidate.contains(launch));
}
