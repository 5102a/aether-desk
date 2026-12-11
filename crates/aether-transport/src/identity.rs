use std::fs;
use std::path::Path;
use std::str::FromStr;

use iroh::{EndpointId, SecretKey};

use crate::TransportError;

/// Load a persisted Ed25519 [`SecretKey`] from `path` (64-char hex), or generate and persist one.
pub fn load_or_generate_secret_key(path: &Path) -> Result<SecretKey, TransportError> {
    if path.exists() {
        let raw = fs::read_to_string(path).map_err(|e| {
            TransportError::Identity(format!("failed to read secret key {}: {e}", path.display()))
        })?;
        let bytes = decode_hex_32(raw.trim())?;
        return Ok(SecretKey::from_bytes(&bytes));
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                TransportError::Identity(format!(
                    "failed to create key directory {}: {e}",
                    parent.display()
                ))
            })?;
        }
    }

    let key = SecretKey::generate();
    let encoded = encode_hex(&key.to_bytes());
    fs::write(path, format!("{encoded}\n")).map_err(|e| {
        TransportError::Identity(format!(
            "failed to write secret key {}: {e}",
            path.display()
        ))
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o600);
        let _ = fs::set_permissions(path, perms);
    }

    Ok(key)
}

/// Parse an `EndpointId` from its canonical string form (hex or z-base-32).
pub fn parse_endpoint_id(s: &str) -> Result<EndpointId, TransportError> {
    EndpointId::from_str(s.trim())
        .map_err(|e| TransportError::InvalidConfig(format!("invalid EndpointId '{s}': {e}")))
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex_32(hex: &str) -> Result<[u8; 32], TransportError> {
    if hex.len() != 64 {
        return Err(TransportError::Identity(format!(
            "expected 64 hex chars for Ed25519 secret key, got {}",
            hex.len()
        )));
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        let hi = from_hex_digit(bytes[i * 2])?;
        let lo = from_hex_digit(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn from_hex_digit(b: u8) -> Result<u8, TransportError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(TransportError::Identity(format!(
            "invalid hex byte 0x{b:02x} in secret key"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_key_persists_and_reloads_deterministically() {
        let tmp_dir =
            std::env::temp_dir().join(format!("aether-desk-key-test-{}", std::process::id()));
        let key_path = tmp_dir.join("host.key");
        let _ = fs::remove_file(&key_path);

        let k1 = load_or_generate_secret_key(&key_path).unwrap();
        let k2 = load_or_generate_secret_key(&key_path).unwrap();
        assert_eq!(k1.public(), k2.public());
        assert_eq!(
            parse_endpoint_id(&k1.public().to_string()).unwrap(),
            k1.public()
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
