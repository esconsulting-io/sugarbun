//! The byte-level half of WebCrypto. The JavaScript half (`CryptoKey`,
//! `SubtleCrypto`, usages, promises) is in the prelude.
//!
//! First cut, per the plan: SHA-256, SHA-384, SHA-512, HMAC, AES-GCM, and
//! ECDSA P-256. Bytes come from the OS CSPRNG through `getrandom`.

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes128Gcm, Aes256Gcm, Nonce};
use hmac::{Hmac, Mac};
use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use p256::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey};
use sha2::{Digest, Sha256, Sha384, Sha512};

#[derive(Debug, PartialEq, Eq)]
pub enum CryptoError {
    NotSupported(String),
    Operation(String),
    Data(String),
}

pub type CResult<T> = Result<T, CryptoError>;

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    getrandom::fill(&mut buf).expect("the OS CSPRNG failed");
    buf
}

pub fn random_uuid() -> String {
    let mut b = random_bytes(16);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hash {
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    pub fn parse(name: &str) -> CResult<Hash> {
        match name.to_ascii_uppercase().as_str() {
            "SHA-256" => Ok(Hash::Sha256),
            "SHA-384" => Ok(Hash::Sha384),
            "SHA-512" => Ok(Hash::Sha512),
            _ => Err(CryptoError::NotSupported(format!(
                "hash {name:?} is not supported (SHA-256, SHA-384, SHA-512)"
            ))),
        }
    }

    /// Block size in bytes, the default HMAC key length.
    pub fn block_len(self) -> usize {
        match self {
            Hash::Sha256 => 64,
            Hash::Sha384 | Hash::Sha512 => 128,
        }
    }
}

pub fn digest(hash: Hash, data: &[u8]) -> Vec<u8> {
    match hash {
        Hash::Sha256 => Sha256::digest(data).to_vec(),
        Hash::Sha384 => Sha384::digest(data).to_vec(),
        Hash::Sha512 => Sha512::digest(data).to_vec(),
    }
}

macro_rules! with_hmac {
    ($hash:expr, $key:expr, |$m:ident| $body:expr) => {
        match $hash {
            Hash::Sha256 => {
                let mut $m = <Hmac<Sha256> as Mac>::new_from_slice($key)
                    .map_err(|e| CryptoError::Data(e.to_string()))?;
                $body
            }
            Hash::Sha384 => {
                let mut $m = <Hmac<Sha384> as Mac>::new_from_slice($key)
                    .map_err(|e| CryptoError::Data(e.to_string()))?;
                $body
            }
            Hash::Sha512 => {
                let mut $m = <Hmac<Sha512> as Mac>::new_from_slice($key)
                    .map_err(|e| CryptoError::Data(e.to_string()))?;
                $body
            }
        }
    };
}

pub fn hmac_sign(hash: Hash, key: &[u8], data: &[u8]) -> CResult<Vec<u8>> {
    with_hmac!(hash, key, |m| {
        m.update(data);
        Ok(m.finalize().into_bytes().to_vec())
    })
}

/// Constant-time comparison.
pub fn hmac_verify(hash: Hash, key: &[u8], sig: &[u8], data: &[u8]) -> CResult<bool> {
    with_hmac!(hash, key, |m| {
        m.update(data);
        Ok(m.verify_slice(sig).is_ok())
    })
}

pub fn aes_gcm(
    encrypt: bool,
    key: &[u8],
    iv: &[u8],
    data: &[u8],
    aad: &[u8],
    tag_bits: u32,
) -> CResult<Vec<u8>> {
    if tag_bits != 128 {
        return Err(CryptoError::NotSupported(
            "AES-GCM tagLength other than 128 is not supported".into(),
        ));
    }
    if iv.len() != 12 {
        return Err(CryptoError::NotSupported(
            "AES-GCM iv must be 12 bytes".into(),
        ));
    }
    let nonce_arr: [u8; 12] = iv.try_into().expect("length checked above");
    let nonce = &Nonce::from(nonce_arr);
    let mut buf = data.to_vec();
    let res = match key.len() {
        16 => {
            let c = Aes128Gcm::new_from_slice(key).map_err(|e| CryptoError::Data(e.to_string()))?;
            if encrypt {
                c.encrypt_in_place(nonce, aad, &mut buf)
            } else {
                c.decrypt_in_place(nonce, aad, &mut buf)
            }
        }
        32 => {
            let c = Aes256Gcm::new_from_slice(key).map_err(|e| CryptoError::Data(e.to_string()))?;
            if encrypt {
                c.encrypt_in_place(nonce, aad, &mut buf)
            } else {
                c.decrypt_in_place(nonce, aad, &mut buf)
            }
        }
        24 => return Err(CryptoError::NotSupported("AES-192 is not supported".into())),
        n => {
            return Err(CryptoError::Data(format!(
                "AES key must be 16 or 32 bytes, got {n}"
            )));
        }
    };
    res.map_err(|_| {
        CryptoError::Operation(
            if encrypt {
                "encryption failed"
            } else {
                "decryption failed"
            }
            .into(),
        )
    })?;
    Ok(buf)
}

/// A new P-256 key pair: 32-byte private scalar, 65-byte uncompressed public point.
pub fn ecdsa_generate() -> (Vec<u8>, Vec<u8>) {
    loop {
        let bytes = random_bytes(32);
        if let Ok(sk) = SigningKey::from_slice(&bytes) {
            let pk = sk
                .verifying_key()
                .to_encoded_point(false)
                .as_bytes()
                .to_vec();
            return (bytes, pk);
        }
    }
}

pub fn ecdsa_public(private: &[u8]) -> CResult<Vec<u8>> {
    let sk = SigningKey::from_slice(private)
        .map_err(|_| CryptoError::Data("invalid P-256 private key".into()))?;
    Ok(sk
        .verifying_key()
        .to_encoded_point(false)
        .as_bytes()
        .to_vec())
}

/// Raw `r || s`, 64 bytes, as WebCrypto returns it.
pub fn ecdsa_sign(hash: Hash, private: &[u8], data: &[u8]) -> CResult<Vec<u8>> {
    let sk = SigningKey::from_slice(private)
        .map_err(|_| CryptoError::Data("invalid P-256 private key".into()))?;
    let sig: Signature = sk
        .sign_prehash(&digest(hash, data))
        .map_err(|e| CryptoError::Operation(e.to_string()))?;
    Ok(sig.to_bytes().to_vec())
}

pub fn ecdsa_verify(hash: Hash, public: &[u8], sig: &[u8], data: &[u8]) -> CResult<bool> {
    let vk = VerifyingKey::from_sec1_bytes(public)
        .map_err(|_| CryptoError::Data("invalid P-256 public key".into()))?;
    let Ok(sig) = Signature::from_slice(sig) else {
        return Ok(false);
    };
    Ok(vk.verify_prehash(&digest(hash, data), &sig).is_ok())
}

pub fn ec_public_to_spki(public: &[u8]) -> CResult<Vec<u8>> {
    let vk = VerifyingKey::from_sec1_bytes(public)
        .map_err(|_| CryptoError::Data("invalid P-256 public key".into()))?;
    Ok(vk
        .to_public_key_der()
        .map_err(|e| CryptoError::Operation(e.to_string()))?
        .into_vec())
}

pub fn ec_public_from_spki(der: &[u8]) -> CResult<Vec<u8>> {
    let vk = VerifyingKey::from_public_key_der(der)
        .map_err(|_| CryptoError::Data("invalid P-256 SPKI".into()))?;
    Ok(vk.to_encoded_point(false).as_bytes().to_vec())
}

pub fn ec_private_to_pkcs8(private: &[u8]) -> CResult<Vec<u8>> {
    let sk = SigningKey::from_slice(private)
        .map_err(|_| CryptoError::Data("invalid P-256 private key".into()))?;
    Ok(sk
        .to_pkcs8_der()
        .map_err(|e| CryptoError::Operation(e.to_string()))?
        .as_bytes()
        .to_vec())
}

pub fn ec_private_from_pkcs8(der: &[u8]) -> CResult<Vec<u8>> {
    let sk = SigningKey::from_pkcs8_der(der)
        .map_err(|_| CryptoError::Data("invalid P-256 PKCS#8".into()))?;
    Ok(sk.to_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn sha256_vector() {
        assert_eq!(
            hex(&digest(Hash::Sha256, b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(digest(Hash::Sha384, b"").len(), 48);
        assert_eq!(digest(Hash::Sha512, b"").len(), 64);
        assert!(Hash::parse("MD5").is_err());
        assert!(Hash::parse("SHA-1").is_err());
    }

    #[test]
    fn hmac_rfc4231_case2() {
        let mac = hmac_sign(Hash::Sha256, b"Jefe", b"what do ya want for nothing?").unwrap();
        assert_eq!(
            hex(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(hmac_verify(Hash::Sha256, b"Jefe", &mac, b"what do ya want for nothing?").unwrap());
        assert!(!hmac_verify(Hash::Sha256, b"Jefe", &mac, b"tampered").unwrap());
    }

    #[test]
    fn aes_gcm_round_trip_and_tamper() {
        let key = random_bytes(32);
        let iv = random_bytes(12);
        let ct = aes_gcm(true, &key, &iv, b"secret", b"aad", 128).unwrap();
        assert_eq!(ct.len(), 6 + 16);
        assert_eq!(
            aes_gcm(false, &key, &iv, &ct, b"aad", 128).unwrap(),
            b"secret"
        );
        let mut bad = ct.clone();
        bad[0] ^= 1;
        assert!(matches!(
            aes_gcm(false, &key, &iv, &bad, b"aad", 128),
            Err(CryptoError::Operation(_))
        ));
        assert!(matches!(
            aes_gcm(true, &key[..24], &iv, b"x", b"", 128),
            Err(CryptoError::NotSupported(_))
        ));
    }

    #[test]
    fn ecdsa_round_trip_and_encodings() {
        let (sk, pk) = ecdsa_generate();
        assert_eq!((sk.len(), pk.len()), (32, 65));
        let sig = ecdsa_sign(Hash::Sha256, &sk, b"msg").unwrap();
        assert_eq!(sig.len(), 64);
        assert!(ecdsa_verify(Hash::Sha256, &pk, &sig, b"msg").unwrap());
        assert!(!ecdsa_verify(Hash::Sha256, &pk, &sig, b"other").unwrap());
        assert_eq!(
            ec_public_from_spki(&ec_public_to_spki(&pk).unwrap()).unwrap(),
            pk
        );
        assert_eq!(
            ec_private_from_pkcs8(&ec_private_to_pkcs8(&sk).unwrap()).unwrap(),
            sk
        );
        assert_eq!(ecdsa_public(&sk).unwrap(), pk);
    }

    #[test]
    fn uuid_shape() {
        let u = random_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(u, random_uuid());
    }
}
