//! Automated checks for the auto-update chain.
//!
//! They cover what the updater plugin relies on: the public key shipped in
//! `tauri.conf.json`, the `latest.json` manifest, and the minisign signature of the
//! installer for this version. The verification calls match tauri-plugin-updater
//! (`verify_signature`), so a wrong key, a stale manifest or a tampered installer fails
//! here instead of on a user's machine.
//!
//! The release checks need `latest.json` in the repo root and the built installer.
//! On a fresh checkout they are skipped with a message.

use base64::Engine;
use minisign_verify::{PublicKey, Signature};
use std::path::PathBuf;

const TAURI_CONF: &str = include_str!("../tauri.conf.json");
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn conf_pubkey_b64() -> String {
    let conf: serde_json::Value = serde_json::from_str(TAURI_CONF).expect("tauri.conf.json parses");
    conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .expect("updater pubkey present")
        .to_string()
}

/// The updater stores keys and signatures as base64 of the minisign text.
fn decode_b64_text(b64: &str) -> String {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .expect("valid base64");
    String::from_utf8(bytes).expect("minisign text is UTF-8")
}

fn embedded_key() -> PublicKey {
    PublicKey::decode(&decode_b64_text(&conf_pubkey_b64())).expect("embedded pubkey parses")
}

fn latest_manifest() -> Option<serde_json::Value> {
    let path = repo_root().join("latest.json");
    let text = std::fs::read_to_string(&path).ok()?;
    Some(serde_json::from_str(&text).expect("latest.json parses"))
}

fn installer_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/release/bundle/nsis")
        .join(format!("Windows Theme Switcher_{VERSION}_x64-setup.exe"))
}

#[test]
fn embedded_pubkey_is_a_valid_minisign_key() {
    let _ = embedded_key();
}

#[test]
fn embedded_pubkey_is_the_release_signing_key() {
    let path = repo_root().join(".tauri").join("themeswitcher.key.pub");
    let Ok(file) = std::fs::read_to_string(&path) else {
        eprintln!("skipped: {} not found", path.display());
        return;
    };
    // The .pub file holds the same base64 string that tauri.conf.json embeds.
    assert_eq!(
        file.trim(),
        conf_pubkey_b64(),
        "tauri.conf.json pubkey does not match the key used to sign releases"
    );
}

#[test]
fn latest_manifest_matches_this_version() {
    let Some(manifest) = latest_manifest() else {
        eprintln!("skipped: latest.json not found (created by scripts/make_release.sh)");
        return;
    };
    assert_eq!(manifest["version"].as_str(), Some(VERSION), "latest.json version");
    let platform = &manifest["platforms"]["windows-x86_64"];
    let url = platform["url"].as_str().expect("windows-x86_64 url");
    assert!(
        url.starts_with(&format!(
            "https://github.com/DashAkoul/windows-theme-switcher/releases/download/v{VERSION}/"
        )),
        "unexpected download url: {url}"
    );
    assert!(
        platform["signature"].as_str().is_some_and(|s| !s.is_empty()),
        "latest.json has no signature"
    );
}

#[test]
fn installer_signature_verifies_with_embedded_key() {
    let Some(manifest) = latest_manifest() else {
        eprintln!("skipped: latest.json not found");
        return;
    };
    let installer = installer_path();
    let Ok(bytes) = std::fs::read(&installer) else {
        eprintln!("skipped: installer not built: {}", installer.display());
        return;
    };
    let sig_b64 = manifest["platforms"]["windows-x86_64"]["signature"]
        .as_str()
        .expect("signature present");
    let signature = Signature::decode(&decode_b64_text(sig_b64)).expect("signature parses");

    embedded_key()
        .verify(&bytes, &signature, true)
        .expect("installer signature verifies with the embedded key");

    // The updater's `require_signed_version` is off by default and this project does not
    // enable it. The installed Tauri CLI may not write `version:` into the trusted comment,
    // so only a version that is present must match.
    let signed_version = signature
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"));
    match signed_version {
        Some(v) => assert_eq!(v, VERSION, "signed version does not match this build"),
        None => eprintln!("note: signature has no version field (require_signed_version is off)"),
    }
}

#[test]
fn tampered_installer_is_rejected() {
    let Some(manifest) = latest_manifest() else {
        eprintln!("skipped: latest.json not found");
        return;
    };
    let Ok(mut bytes) = std::fs::read(installer_path()) else {
        eprintln!("skipped: installer not built");
        return;
    };
    let sig_b64 = manifest["platforms"]["windows-x86_64"]["signature"]
        .as_str()
        .expect("signature present");
    let signature = Signature::decode(&decode_b64_text(sig_b64)).expect("signature parses");
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    assert!(
        embedded_key().verify(&bytes, &signature, true).is_err(),
        "a modified installer must not verify"
    );
}
