//! Saved connections and query history under %APPDATA%\NightDB.
//! Passwords are encrypted for the current Windows user (DPAPI).
use std::path::PathBuf;

use nightdb_core::model::ConnectionConfig;
use serde::{Deserialize, Serialize};

const HISTORY_LIMIT: usize = 500;
const PREFIX: &str = "dpapi:";

/// Settings folder; `NIGHTDB_CONFIG_DIR` overrides it (portable use and tests).
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("NIGHTDB_CONFIG_DIR") {
        return Some(dir.into());
    }
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("NightDB"))
}

pub(crate) fn write(name: &str, json: &str) -> std::io::Result<()> {
    let dir = config_dir().ok_or_else(|| std::io::Error::other("no settings folder"))?;
    std::fs::create_dir_all(&dir)?;
    let target = dir.join(name);
    // Replace atomically so a crash cannot truncate the file.
    let temp = dir.join(format!("{name}.tmp"));
    std::fs::write(&temp, json)?;
    std::fs::rename(temp, target)
}

pub(crate) fn read<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    let path = config_dir()?.join(name);
    let raw = std::fs::read_to_string(&path).ok()?;
    match serde_json::from_str(&raw) {
        Ok(value) => Some(value),
        Err(_) => {
            // Keep the unreadable file instead of overwriting it on the next save.
            let _ = std::fs::rename(&path, path.with_extension("json.bak"));
            None
        }
    }
}

/// `None` on the very first start.
pub fn load_connections() -> Option<Vec<ConnectionConfig>> {
    let mut list: Vec<ConnectionConfig> = read("connections.json")?;
    for c in &mut list {
        c.password = decrypt(&c.password);
        c.ssh.password = decrypt(&c.ssh.password);
        c.ssh.passphrase = decrypt(&c.ssh.passphrase);
    }
    Some(list)
}

pub fn save_connections(connections: &[ConnectionConfig]) -> Result<(), String> {
    let list: Vec<ConnectionConfig> = connections
        .iter()
        .map(|c| {
            let mut copy = c.clone();
            copy.password = encrypt(&c.password);
            copy.ssh.password = encrypt(&c.ssh.password);
            copy.ssh.passphrase = encrypt(&c.ssh.passphrase);
            copy
        })
        .collect();
    let json = serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?;
    write("connections.json", &json).map_err(|e| format!("Could not save connections: {e}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub time: String,
    pub connection: String,
    pub sql: String,
}

#[derive(Default)]
pub struct History {
    pub entries: Vec<HistoryEntry>,
}

impl History {
    pub fn load() -> Self {
        Self {
            entries: read("history.json").unwrap_or_default(),
        }
    }

    pub fn push(&mut self, connection: &str, sql: &str) {
        let sql = sql.trim();
        if sql.is_empty() {
            return;
        }
        self.entries
            .retain(|e| e.sql != sql || e.connection != connection);
        self.entries.push(HistoryEntry {
            time: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            connection: connection.to_string(),
            sql: sql.to_string(),
        });
        let extra = self.entries.len().saturating_sub(HISTORY_LIMIT);
        self.entries.drain(..extra);
        self.save();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.save();
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_string(&self.entries) {
            let _ = write("history.json", &json);
        }
    }
}

#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;

    #[repr(C)]
    struct Blob {
        len: u32,
        data: *mut u8,
    }

    #[link(name = "crypt32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *const c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *const c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }

    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    /// Never show UI from a background call.
    const NO_UI: u32 = 1;

    pub fn transform(data: &[u8], protect: bool) -> Option<Vec<u8>> {
        let input = Blob {
            len: data.len() as u32,
            data: data.as_ptr() as *mut u8,
        };
        let mut output = Blob {
            len: 0,
            data: std::ptr::null_mut(),
        };
        // SAFETY: `input` borrows `data` for the call; the output buffer is copied and freed.
        unsafe {
            let ok = if protect {
                CryptProtectData(
                    &input,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    NO_UI,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    NO_UI,
                    &mut output,
                )
            };
            if ok == 0 || output.data.is_null() {
                return None;
            }
            let out = std::slice::from_raw_parts(output.data, output.len as usize).to_vec();
            LocalFree(output.data as *mut c_void);
            Some(out)
        }
    }
}

#[cfg(windows)]
fn encrypt(password: &str) -> String {
    if password.is_empty() {
        return String::new();
    }
    // Without encryption the password is not stored at all.
    dpapi::transform(password.as_bytes(), true)
        .map(|b| {
            let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
            format!("{PREFIX}{hex}")
        })
        .unwrap_or_default()
}

#[cfg(windows)]
fn decrypt(stored: &str) -> String {
    let Some(hex) = stored.strip_prefix(PREFIX) else {
        return stored.to_string();
    };
    let bytes: Option<Vec<u8>> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok())
        .collect();
    bytes
        .and_then(|b| dpapi::transform(&b, false))
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default()
}

#[cfg(not(windows))]
fn encrypt(_password: &str) -> String {
    let _ = PREFIX;
    String::new()
}

#[cfg(not(windows))]
fn decrypt(stored: &str) -> String {
    stored.to_string()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn password_roundtrip_is_not_plain_text() {
        let stored = encrypt("s3cret pä$$");
        assert!(stored.starts_with(PREFIX) && !stored.contains("s3cret"));
        assert_eq!(decrypt(&stored), "s3cret pä$$");
    }

    #[test]
    fn ssh_secrets_are_encrypted_too() {
        let stored_pw = encrypt("ssh-pass");
        let stored_pp = encrypt("key-passphrase");
        assert!(stored_pw.starts_with(PREFIX) && !stored_pw.contains("ssh-pass"));
        assert!(stored_pp.starts_with(PREFIX) && !stored_pp.contains("key-passphrase"));
        assert_eq!(decrypt(&stored_pw), "ssh-pass");
        assert_eq!(decrypt(&stored_pp), "key-passphrase");
    }
}
