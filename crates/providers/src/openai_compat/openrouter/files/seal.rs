//! Seal only parsed PDF annotations. The native replay MAC separately binds
//! this ciphertext to every visible part and tool argument of the assistant.
//! Version identifies the HKDF domain, key algorithm and binary framing.

use opencode_core::image::{decode_base64, encode_base64};
use ring::{
    aead::{self, Aad, LessSafeKey, Nonce, UnboundKey},
    hkdf,
    rand::{SecureRandom, SystemRandom},
};
use zeroize::Zeroizing;

const CONTEXT: &[u8] = b"TruongCode OpenRouter PDF annotations AES-256-GCM v1";
const SALT_LEN: usize = 32;
const HEADER_LEN: usize = SALT_LEN + aead::NONCE_LEN;
const TAG_LEN: usize = 16;
const MAX_FRAME: usize = HEADER_LEN + super::MAX_JSON + TAG_LEN;

fn key(secret: &[u8; 32], salt: &[u8]) -> Option<LessSafeKey> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, salt);
    let prk = salt.extract(secret);
    let info = [CONTEXT];
    let key = prk.expand(&info, &aead::AES_256_GCM).ok()?;
    Some(LessSafeKey::new(UnboundKey::from(key)))
}

/// Store salt || nonce || ciphertext || tag as one bounded base64 value.
/// Never substitute unencrypted data if a random source or encryption fails.
pub(super) fn encrypt(
    secret: &[u8; 32],
    origin: &blake3::Hash,
    mut json: Zeroizing<Vec<u8>>,
) -> Option<String> {
    if json.is_empty() || json.len() > super::MAX_JSON {
        return None;
    }
    let mut frame = vec![0; HEADER_LEN];
    SystemRandom::new().fill(&mut frame).ok()?;
    let (salt, nonce) = frame.split_at(SALT_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    key(secret, salt)?
        .seal_in_place_append_tag(nonce, Aad::from(origin.as_bytes()), &mut *json)
        .ok()?;
    frame.extend_from_slice(&json);
    Some(encode_base64(&frame))
}

pub(super) fn decrypt(
    secret: &[u8; 32],
    origin: &blake3::Hash,
    encoded: &str,
) -> Option<Zeroizing<Vec<u8>>> {
    if encoded.len() > MAX_FRAME.div_ceil(3) * 4 {
        return None;
    }
    let mut frame = Zeroizing::new(decode_base64(encoded).ok()?);
    if frame.len() <= HEADER_LEN + TAG_LEN || frame.len() > MAX_FRAME {
        return None;
    }
    let (header, ciphertext) = frame.split_at_mut(HEADER_LEN);
    let (salt, nonce) = header.split_at(SALT_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let plaintext = key(secret, salt)?
        .open_in_place(nonce, Aad::from(origin.as_bytes()), ciphertext)
        .ok()?;
    Some(Zeroizing::new(plaintext.to_vec()))
}
