//! Server passwords and tokens.
//!
//! Stored in the desktop's Secret Service (KWallet, GNOME Keyring, KeePassXC).
//! Only when no Secret Service is running they go to a file in the
//! configuration folder that only the user can read.

use std::collections::BTreeMap;

use crate::config;

const SERVICE: &str = "canora";

fn fallback_path() -> std::path::PathBuf {
    config::config_dir().join("secrets.json")
}

fn read_fallback() -> BTreeMap<String, String> {
    std::fs::read(fallback_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_fallback(map: &BTreeMap<String, String>) -> Result<(), String> {
    let bytes = serde_json::to_vec(map).map_err(|e| e.to_string())?;
    config::write_private(&fallback_path(), &bytes).map_err(|e| e.to_string())
}

/// A test copy (`CANORA_HOME`) keeps its secrets to itself and never
/// touches the desktop keyring.
fn isolated() -> bool {
    std::env::var_os("CANORA_HOME").is_some_and(|v| !v.is_empty())
}

fn entry(id: &str) -> Option<keyring::Entry> {
    if isolated() {
        return None;
    }
    keyring::Entry::new(SERVICE, id).ok()
}

/// Where secrets end up, for the settings page.
pub fn backend_name() -> &'static str {
    if isolated() {
        return "private file";
    }
    match keyring::Entry::store_status() {
        Ok(()) => "system keyring",
        Err(_) => "private file",
    }
}

pub fn store(id: &str, secret: &str) -> Result<(), String> {
    if let Some(entry) = entry(id)
        && entry.set_password(secret).is_ok()
    {
        // Drop a copy an earlier run may have left in the file.
        let mut map = read_fallback();
        if map.remove(id).is_some() {
            let _ = write_fallback(&map);
        }
        return Ok(());
    }
    let mut map = read_fallback();
    map.insert(id.to_string(), secret.to_string());
    write_fallback(&map)
}

pub fn load(id: &str) -> Option<String> {
    if let Some(entry) = entry(id)
        && let Ok(secret) = entry.get_password()
    {
        return Some(secret);
    }
    read_fallback().get(id).cloned()
}

pub fn delete(id: &str) {
    if let Some(entry) = entry(id) {
        let _ = entry.delete_credential();
    }
    let mut map = read_fallback();
    if map.remove(id).is_some() {
        let _ = write_fallback(&map);
    }
}
