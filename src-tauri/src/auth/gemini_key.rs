//! The Gemini API key, for running the Gemini provider (`agy`) on the Gemini API instead of a
//! Google account sign-in.
//!
//! The key lives in the operating system's credential store (macOS Keychain, Windows Credential
//! Manager), never in Condurence's own files or database, and it is never sent to the frontend.
//! `agy` takes it as `GEMINI_API_KEY` together with `modelProvider: "gemini"` in its per-session
//! `--settings`, which is what `agy`'s changelog documents for direct Gemini API use.

use std::sync::RwLock;

#[cfg_attr(test, allow(unused_imports))]
use crate::error::{AppError, AppResult};

/// The credential store entry: service and account names.
#[cfg_attr(test, allow(dead_code))]
const SERVICE: &str = "Condurence";
#[cfg_attr(test, allow(dead_code))]
const ACCOUNT: &str = "gemini-api-key";

/// Where the key is kept, as shown in Settings.
pub const STORE_NAME: &str = if cfg!(windows) { "Windows Credential Manager" } else if cfg!(target_os = "macos") { "macOS Keychain" } else { "the system keyring" };

/// The environment variable `agy` reads the key from.
pub const ENV_VAR: &str = "GEMINI_API_KEY";

/// The `agy` settings that select the Gemini API for a session.
pub fn api_settings() -> serde_json::Value {
    serde_json::json!({ "modelProvider": "gemini" })
}

/// The key as last read or saved. `None` until the store has been read once.
static CACHE: RwLock<Option<Option<String>>> = RwLock::new(None);

/// A key's shape: printable ASCII with no spaces, so it can never break an argument or variable.
pub fn validate(key: &str) -> AppResult<String> {
    let key = key.trim();
    if key.is_empty() {
        crate::error::bail!("the API key is empty");
    }
    if key.len() > 256 || !key.chars().all(|c| c.is_ascii_graphic()) {
        crate::error::bail!("that does not look like a Gemini API key");
    }
    Ok(key.to_string())
}

/// The saved key, when there is one. Read from the credential store once, then cached.
pub fn get() -> Option<String> {
    if let Some(cached) = CACHE.read().ok().and_then(|cache| cache.clone()) {
        return cached;
    }
    // Only a settled answer is cached. A store that cannot be read right now (locked, access
    // refused) is retried on the next call instead of being remembered as "no key".
    let loaded = store::read().ok()?;
    if let Ok(mut cache) = CACHE.write() {
        *cache = Some(loaded.clone());
    }
    loaded
}

/// Whether a key is saved.
pub fn is_saved() -> bool {
    get().is_some()
}

/// Saves `key` to the credential store, replacing any earlier key.
pub fn set(key: &str) -> AppResult<()> {
    let key = validate(key)?;
    store::write(&key)?;
    if let Ok(mut cache) = CACHE.write() {
        *cache = Some(Some(key));
    }
    Ok(())
}

/// Removes the saved key. Removing a key that is not there succeeds.
pub fn clear() -> AppResult<()> {
    store::delete()?;
    if let Ok(mut cache) = CACHE.write() {
        *cache = Some(None);
    }
    Ok(())
}

/// The environment an `agy` process needs for the saved key: `GEMINI_API_KEY`, or nothing.
pub fn agy_env() -> Vec<(String, String)> {
    env_for(get().as_deref())
}

fn env_for(key: Option<&str>) -> Vec<(String, String)> {
    key.map(|key| vec![(ENV_VAR.to_string(), key.to_string())]).unwrap_or_default()
}

/// Arguments that put an `agy` session on the Gemini API when a key is saved, or none.
/// `--settings` applies to this session only and is never written to the user's settings.
pub fn agy_args() -> Vec<String> {
    args_for(is_saved())
}

fn args_for(saved: bool) -> Vec<String> {
    if saved {
        vec!["--settings".into(), api_settings().to_string()]
    } else {
        vec![]
    }
}

#[cfg(not(test))]
mod store {
    use super::*;

    fn entry() -> AppResult<keyring::Entry> {
        keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| AppError::msg(format!("cannot open the credential store: {e}")))
    }

    /// `Ok(None)` when no key is saved; `Err` when the store could not be read.
    pub fn read() -> AppResult<Option<String>> {
        match entry()?.get_password() {
            Ok(key) => Ok(Some(key).filter(|key| !key.trim().is_empty())),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(AppError::msg(format!("cannot read the API key: {e}"))),
        }
    }

    pub fn write(key: &str) -> AppResult<()> {
        entry()?.set_password(key).map_err(|e| AppError::msg(format!("cannot save the API key: {e}")))
    }

    pub fn delete() -> AppResult<()> {
        match entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(AppError::msg(format!("cannot remove the API key: {e}"))),
        }
    }
}

/// Unit tests never touch the real credential store.
#[cfg(test)]
mod store {
    use super::*;
    use std::sync::Mutex;

    static MEMORY: Mutex<Option<String>> = Mutex::new(None);

    pub fn read() -> AppResult<Option<String>> {
        Ok(MEMORY.lock().unwrap().clone())
    }

    pub fn write(key: &str) -> AppResult<()> {
        *MEMORY.lock().unwrap() = Some(key.to_string());
        Ok(())
    }

    pub fn delete() -> AppResult<()> {
        *MEMORY.lock().unwrap() = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_that_could_break_an_argument_are_refused() {
        assert_eq!(validate("  AIzaSyExample_123-abc  ").unwrap(), "AIzaSyExample_123-abc");
        assert!(validate("").is_err());
        assert!(validate("   ").is_err());
        assert!(validate("two words").is_err());
        assert!(validate("line\nbreak").is_err());
        assert!(validate(&"x".repeat(257)).is_err());
    }

    // The saved key is process-wide, so these check the pure helpers: other tests launching `agy`
    // in parallel must never see a key appear.
    #[test]
    fn a_key_puts_agy_on_the_gemini_api_and_no_key_leaves_it_alone() {
        assert_eq!(env_for(Some("AIzaTestKey")), vec![(ENV_VAR.to_string(), "AIzaTestKey".to_string())]);
        assert_eq!(args_for(true), vec!["--settings".to_string(), r#"{"modelProvider":"gemini"}"#.to_string()]);
        assert!(env_for(None).is_empty() && args_for(false).is_empty());
    }
}
