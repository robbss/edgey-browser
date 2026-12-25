use crate::app::{enqueue_bg_event, BgEvent, PendingVaultAction};
use crate::storage::Storage;
use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use std::time::Instant;
use url::Url;
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows_core::HSTRING;

const MASTER_KEY_META: &str = "vault_master_key";

pub struct VaultService {
    unlocked_key: Option<[u8; 32]>,
    manager_unlocked: bool,
    last_activity: Option<Instant>,
}

fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

impl Drop for VaultService {
    fn drop(&mut self) {
        self.lock();
    }
}

impl VaultService {
    pub fn new() -> Self {
        Self {
            unlocked_key: None,
            manager_unlocked: false,
            last_activity: None,
        }
    }

    pub fn is_unlocked(&self) -> bool {
        self.unlocked_key.is_some()
    }

    pub fn is_manager_unlocked(&self) -> bool {
        self.unlocked_key.is_some() && self.manager_unlocked
    }

    pub fn touch(&mut self) {
        if self.is_manager_unlocked() {
            self.last_activity = Some(Instant::now());
        }
    }

    pub fn lock(&mut self) {
        if let Some(ref mut key) = self.unlocked_key {
            zeroize_bytes(key);
        }
        self.unlocked_key = None;
        self.manager_unlocked = false;
        self.last_activity = None;
    }

    /// Locks the vault if idle >= `timeout_minutes` (0 disables auto-lock). Returns true if locked.
    pub fn check_auto_lock(&mut self, timeout_minutes: u64) -> bool {
        if timeout_minutes == 0 {
            return false;
        }
        let Some(last) = self.last_activity else {
            return false;
        };
        if last.elapsed().as_secs() >= timeout_minutes * 60 {
            self.lock();
            return true;
        }
        false
    }

    pub fn unlock_with_dpapi(&mut self, storage: &Storage) -> Result<(), String> {
        if self.unlocked_key.is_some() {
            return Ok(());
        }
        let stored = storage
            .try_get_meta(MASTER_KEY_META)
            .map_err(|e| format!("Could not read the vault master key: {e}"))?;
        let key: [u8; 32] = if let Some(hex_str) = stored {
            let wrapped = hex_decode(&hex_str)?;
            let mut plain = dpapi_unprotect(&wrapped)?;
            if plain.len() != 32 {
                zeroize_bytes(&mut plain);
                return Err("Vault master key has invalid length".to_string());
            }
            let mut k = [0u8; 32];
            k.copy_from_slice(&plain);
            zeroize_bytes(&mut plain);
            k
        } else {
            // A new key would make every existing password undecryptable.
            if storage.has_vault_credentials().map_err(|e| e.to_string())? {
                return Err("Vault master key is missing but saved passwords exist".to_string());
            }
            let mut k = [0u8; 32];
            aes_gcm::aead::rand_core::RngCore::fill_bytes(&mut OsRng, &mut k);
            let wrapped = dpapi_protect(&k)?;
            storage
                .set_meta(MASTER_KEY_META, &hex_encode(&wrapped))
                .map_err(|e| format!("Could not store the vault master key: {e}"))?;
            k
        };
        self.unlocked_key = Some(key);
        Ok(())
    }

    pub fn unlock_manager_with_dpapi(&mut self, storage: &Storage) -> Result<(), String> {
        self.unlock_with_dpapi(storage)?;
        self.manager_unlocked = true;
        self.last_activity = Some(Instant::now());
        Ok(())
    }

    pub fn encrypt_password(
        &self,
        origin: &str,
        username: &str,
        password: &str,
    ) -> Result<(Vec<u8>, Vec<u8>), String> {
        let Some(key) = self.unlocked_key else {
            return Err("Vault is locked".to_string());
        };
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
        let mut nonce_bytes = [0u8; 12];
        aes_gcm::aead::rand_core::RngCore::fill_bytes(&mut OsRng, &mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let aad = format!("{origin}|{username}");
        let ct = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: password.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|e| format!("Encrypt failed: {e}"))?;
        Ok((nonce_bytes.to_vec(), ct))
    }

    pub fn decrypt_password(
        &self,
        origin: &str,
        username: &str,
        nonce_bytes: &[u8],
        ct: &[u8],
    ) -> Result<String, String> {
        let Some(key) = self.unlocked_key else {
            return Err("Vault is locked".to_string());
        };
        if nonce_bytes.len() != 12 {
            return Err("Invalid nonce length".to_string());
        }
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
        let nonce = Nonce::from_slice(nonce_bytes);
        let aad = format!("{origin}|{username}");
        let plain = cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ct,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "Decryption failed (wrong key or tampered data)".to_string())?;
        String::from_utf8(plain).map_err(|e| e.to_string())
    }
}

pub fn normalize_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let url = Url::parse(&candidate).ok()?;
    match url.scheme() {
        "http" | "https" => {
            let host = url.host_str()?.to_ascii_lowercase();
            match url.port() {
                Some(port) => Some(format!("{}://{}:{}", url.scheme(), host, port)),
                None => Some(format!("{}://{}", url.scheme(), host)),
            }
        }
        _ => None,
    }
}

/// Returns `[origin]` plus its same-scheme, same-port `www.`-toggled variant
/// (e.g. `https://reddit.com` <-> `https://www.reddit.com`).
pub fn origin_www_variants(origin: &str) -> Vec<String> {
    let Some(norm) = normalize_origin(origin) else {
        return Vec::new();
    };
    let mut out = vec![norm.clone()];
    let Some(url) = Url::parse(&norm).ok() else {
        return out;
    };
    let Some(host) = url.host_str() else {
        return out;
    };
    let alt_host = if let Some(stripped) = host.strip_prefix("www.") {
        if stripped.contains('.') {
            Some(stripped.to_string())
        } else {
            None
        }
    } else if host.contains('.') && host.parse::<std::net::Ipv4Addr>().is_err() && !host.starts_with('[') {
        Some(format!("www.{host}"))
    } else {
        None
    };
    if let Some(ah) = alt_host {
        let alt = match url.port() {
            Some(port) => format!("{}://{}:{}", url.scheme(), ah, port),
            None => format!("{}://{}", url.scheme(), ah),
        };
        if alt != norm {
            out.push(alt);
        }
    }
    out
}

pub fn origins_match_site(a: &str, b: &str) -> bool {
    let (Some(na), Some(nb)) = (normalize_origin(a), normalize_origin(b)) else {
        return false;
    };
    na == nb || origin_www_variants(&na).contains(&nb)
}

const PASSPHRASE_WORDS: &[&str] = &[
    "amber", "anchor", "atlas", "badge", "basalt", "beacon", "birch", "blade", "breeze", "bridge",
    "brook", "canyon", "carbon", "cedar", "chalk", "cinder", "cipher", "cliff", "cloud", "clover",
    "cobalt", "comet", "copper", "coral", "crane", "crest", "crown", "delta", "drift", "dune",
    "ember", "falcon", "fathom", "fern", "field", "flint", "forge", "frost", "gable", "glade",
    "glass", "glide", "grain", "granite", "grove", "harbor", "haven", "hazel", "hearth", "heron",
    "hollow", "horizon", "iron", "island", "ivory", "jasper", "juniper", "keel", "kelp", "kestrel",
    "lantern", "larch", "latch", "ledge", "lichen", "linden", "linen", "lodge", "maple", "marble",
    "marsh", "meadow", "mesa", "metal", "mirror", "moss", "nebula", "nickel", "north", "notch",
    "oak", "obsidian", "ocean", "olive", "onyx", "orbit", "osprey", "oxide", "pebble", "pewter",
    "pine", "plume", "pocket", "prism", "quartz", "quill", "rapid", "raven", "reef", "ridge",
    "river", "robin", "sable", "saddle", "sage", "scroll", "shadow", "shale", "shore", "silver",
    "slate", "smoke", "spark", "spruce", "steel", "stone", "stream", "summit", "swift", "thistle",
    "timber", "torch", "trail", "vault", "velvet", "vertex", "willow", "zenith",
];

/// Generates a cryptographically random password (`passphrase=false`) or readable
/// 4-word + 2-digit passphrase (`passphrase=true`) using `OsRng`.
pub fn generate_password(length: usize, passphrase: bool) -> String {
    use aes_gcm::aead::rand_core::RngCore;
    let mut rng = OsRng;
    if passphrase {
        let mut words = Vec::with_capacity(5);
        for _ in 0..4 {
            let idx = (rng.next_u32() as usize) % PASSPHRASE_WORDS.len();
            words.push(PASSPHRASE_WORDS[idx].to_string());
        }
        let num = rng.next_u32() % 100;
        words.push(format!("{num:02}"));
        return words.join("-");
    }

    const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
    const DIGITS: &[u8] = b"23456789";
    const SYMBOLS: &[u8] = b"!@#$%^&*-_=+?";
    const ALL: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%^&*-_=+?";

    let target_len = length.clamp(8, 64);
    let mut chars: Vec<u8> = Vec::with_capacity(target_len);
    chars.push(UPPER[(rng.next_u32() as usize) % UPPER.len()]);
    chars.push(LOWER[(rng.next_u32() as usize) % LOWER.len()]);
    chars.push(DIGITS[(rng.next_u32() as usize) % DIGITS.len()]);
    chars.push(SYMBOLS[(rng.next_u32() as usize) % SYMBOLS.len()]);
    while chars.len() < target_len {
        chars.push(ALL[(rng.next_u32() as usize) % ALL.len()]);
    }
    // Fisher-Yates shuffle
    for i in (1..chars.len()).rev() {
        let j = (rng.next_u32() as usize) % (i + 1);
        chars.swap(i, j);
    }
    String::from_utf8(chars).expect("ASCII password bytes")
}

pub fn request_windows_hello_async(prompt: String, pending_action: PendingVaultAction) {
    std::thread::spawn(move || {
        let ok = unsafe {
            let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let res = verify_user_consent(&prompt);
            if com_ok {
                CoUninitialize();
            }
            res
        };
        enqueue_bg_event(BgEvent::VaultAuthCompleted { ok, pending_action });
    });
}

fn verify_user_consent(prompt: &str) -> bool {
    let avail = match UserConsentVerifier::CheckAvailabilityAsync().and_then(|op| op.join()) {
        Ok(a) => a,
        Err(_) => return true, // gracefully fall back to DPAPI if WinRT verifier unavailable
    };

    match avail {
        UserConsentVerifierAvailability::Available => {
            let msg = HSTRING::from(prompt);
            matches!(
                UserConsentVerifier::RequestVerificationAsync(&msg).and_then(|op| op.join()),
                Ok(UserConsentVerificationResult::Verified)
            )
        }
        // Device without Windows Hello / PIN configured falls back to OS-bound DPAPI.
        UserConsentVerifierAvailability::DeviceNotPresent
        | UserConsentVerifierAvailability::NotConfiguredForUser
        | UserConsentVerifierAvailability::DisabledByPolicy => true,
        _ => false,
    }
}

pub fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    let cb = u32::try_from(plain.len())
        .map_err(|_| "Input exceeds DPAPI size limit".to_string())?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: cb,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(&input, None, None, None, None, 0, &mut output)
            .map_err(|e| format!("DPAPI protect failed: {e}"))?;
        let vec = if output.pbData.is_null() || output.cbData == 0 {
            Vec::new()
        } else {
            let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
            slice.to_vec()
        };
        if !output.pbData.is_null() {
            let _ = LocalFree(Some(HLOCAL(output.pbData as *mut _)));
        }
        Ok(vec)
    }
}

pub fn dpapi_unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
    let cb = u32::try_from(blob.len())
        .map_err(|_| "Input exceeds DPAPI size limit".to_string())?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: cb,
        pbData: blob.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&input, None, None, None, None, 0, &mut output)
            .map_err(|e| format!("DPAPI unprotect failed: {e}"))?;
        let vec = if output.pbData.is_null() || output.cbData == 0 {
            Vec::new()
        } else {
            let slice = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
            let out = slice.to_vec();
            zeroize_bytes(slice);
            out
        };
        if !output.pbData.is_null() {
            let _ = LocalFree(Some(HLOCAL(output.pbData as *mut _)));
        }
        Ok(vec)
    }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub(crate) fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return Err("Invalid hex string".to_string());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| e.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_gcm_round_trip_and_aad_check() {
        let mut vault = VaultService::new();
        vault.unlocked_key = Some([0x42u8; 32]);
        let (nonce, ct) = vault
            .encrypt_password("https://github.com", "robbi", "super-secret-pw")
            .unwrap();
        let dec = vault
            .decrypt_password("https://github.com", "robbi", &nonce, &ct)
            .unwrap();
        assert_eq!(dec, "super-secret-pw");

        // Wrong origin must fail AAD verification
        assert!(vault
            .decrypt_password("https://evil.example", "robbi", &nonce, &ct)
            .is_err());
        // Wrong username must fail AAD verification
        assert!(vault
            .decrypt_password("https://github.com", "other", &nonce, &ct)
            .is_err());
    }

    #[test]
    fn dpapi_protect_unprotect_round_trip() {
        let secret = b"edgey-vault-master-key-32-bytes!";
        let wrapped = dpapi_protect(secret).expect("DPAPI protect should succeed");
        assert_ne!(wrapped.as_slice(), secret);
        let unwrapped = dpapi_unprotect(&wrapped).expect("DPAPI unprotect should succeed");
        assert_eq!(unwrapped.as_slice(), secret);
    }

    #[test]
    fn origin_normalization() {
        assert_eq!(
            normalize_origin("https://GitHub.com/login?foo=bar").as_deref(),
            Some("https://github.com")
        );
        assert_eq!(
            normalize_origin("localhost:3000").as_deref(),
            Some("https://localhost:3000")
        );
        assert_eq!(normalize_origin("edgey://newtab"), None);
    }

    #[test]
    fn origin_www_matching() {
        assert_eq!(
            origin_www_variants("https://reddit.com"),
            vec!["https://reddit.com", "https://www.reddit.com"]
        );
        assert_eq!(
            origin_www_variants("https://www.reddit.com:8443"),
            vec!["https://www.reddit.com:8443", "https://reddit.com:8443"]
        );
        assert!(origins_match_site("https://reddit.com", "https://www.reddit.com"));
        assert!(origins_match_site("https://www.github.com", "https://github.com"));
        assert!(origins_match_site("https://github.com:443", "https://github.com"));
        assert!(!origins_match_site("http://github.com", "https://github.com"));
        assert!(!origins_match_site("https://evil.github.com", "https://github.com"));
        assert!(!origins_match_site("https://reddit.com:8080", "https://www.reddit.com:9090"));
    }

    #[test]
    fn password_generator_random_and_passphrase() {
        let pw = generate_password(20, false);
        assert_eq!(pw.len(), 20);
        assert!(pw.chars().any(|c| c.is_ascii_uppercase()));
        assert!(pw.chars().any(|c| c.is_ascii_lowercase()));
        assert!(pw.chars().any(|c| c.is_ascii_digit()));
        assert!(pw.chars().any(|c| !c.is_ascii_alphanumeric()));

        let phrase = generate_password(20, true);
        let parts: Vec<&str> = phrase.split('-').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[4].len(), 2);
        assert!(parts[4].chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn hex_decode_rejects_non_ascii_and_lock_clears_key() {
        assert!(hex_decode("éé").is_err()); // 4 bytes, non-ASCII
        assert!(hex_decode("abc").is_err());
        assert_eq!(hex_decode("0aff").unwrap(), vec![0x0a, 0xff]);

        let mut vault = VaultService::new();
        vault.unlocked_key = Some([0x7fu8; 32]);
        vault.manager_unlocked = true;
        vault.last_activity = Some(Instant::now());
        assert!(vault.is_unlocked());
        assert!(vault.is_manager_unlocked());
        vault.lock();
        assert!(!vault.is_unlocked());
        assert!(!vault.is_manager_unlocked());
        assert!(vault.last_activity.is_none());
    }

    #[test]
    fn dpapi_unlock_keeps_manager_locked_until_manager_unlock() {
        let dir = std::env::temp_dir().join(format!(
            "edgey_vault_manager_lock_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Storage::open(&dir.join("test.db")).expect("open temp storage");

        let mut vault = VaultService::new();
        vault.unlock_with_dpapi(&storage).expect("dpapi unlock");
        assert!(vault.is_unlocked());
        assert!(!vault.is_manager_unlocked());
        assert!(vault.last_activity.is_none());

        let (nonce, ct) = vault
            .encrypt_password("https://example.com", "alice", "hunter2")
            .expect("encrypt after dpapi unlock");
        let dec = vault
            .decrypt_password("https://example.com", "alice", &nonce, &ct)
            .expect("decrypt after dpapi unlock");
        assert_eq!(dec, "hunter2");

        vault
            .unlock_manager_with_dpapi(&storage)
            .expect("manager unlock");
        assert!(vault.is_unlocked());
        assert!(vault.is_manager_unlocked());
        assert!(vault.last_activity.is_some());

        vault.lock();
        assert!(!vault.is_unlocked());
        assert!(!vault.is_manager_unlocked());
        assert!(vault.last_activity.is_none());

        drop(storage);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
