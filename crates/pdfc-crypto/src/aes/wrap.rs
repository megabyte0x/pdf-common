//! AES key wrap (RFC 3394, NIST SP 800-38F "KW"): encrypts a key under
//! another key, with a built-in check that the right wrapping key was
//! used. PDF's integrity protection (ISO/TS 32004) wraps its MAC key with
//! it.

use super::Aes;
use crate::error::CryptoError;
use crate::util::constant_time_eq;

/// The check value in front of every wrapped key (RFC 3394 section 2.2.3.1).
const CHECK: [u8; 8] = [0xA6; 8];
/// Longest key data accepted, in bytes. Keys are tens of bytes; the limit
/// keeps the step counter in 32 bits.
const KEY_DATA_MAX: usize = 1 << 16;

impl Aes {
    /// Wraps `key_data`, which must be a whole number of 8-byte blocks and
    /// at least two. The result is 8 bytes longer.
    ///
    /// # Errors
    ///
    /// [`CryptoError::InvalidDataLength`] for any other length.
    ///
    /// # Examples
    ///
    /// ```
    /// use pdfc_crypto::aes::Aes;
    /// // RFC 3394 section 4.1.
    /// let kek: Vec<u8> = (0u8..16).collect();
    /// let key = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
    ///            0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
    /// let cipher = Aes::new(&kek)?;
    /// let wrapped = cipher.key_wrap(&key)?;
    /// assert_eq!(
    ///     pdfc_crypto::to_hex(&wrapped),
    ///     "1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5"
    /// );
    /// assert_eq!(cipher.key_unwrap(&wrapped)?, key);
    /// # Ok::<(), pdfc_crypto::CryptoError>(())
    /// ```
    pub fn key_wrap(&self, key_data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let (blocks, rest) = key_data.as_chunks::<8>();
        if blocks.len() < 2 || !rest.is_empty() || key_data.len() > KEY_DATA_MAX {
            return Err(CryptoError::InvalidDataLength);
        }
        let mut registers: Vec<[u8; 8]> = blocks.to_vec();
        let mut check = CHECK;
        let count = registers.len() as u64;
        for round in 0..6u64 {
            for (index, register) in registers.iter_mut().enumerate() {
                let mut block = [0u8; 16];
                block[..8].copy_from_slice(&check);
                block[8..].copy_from_slice(register);
                self.encrypt_block(&mut block);
                let step = count * round + index as u64 + 1;
                check.copy_from_slice(&block[..8]);
                for (byte, mask) in check.iter_mut().zip(step.to_be_bytes()) {
                    *byte ^= mask;
                }
                register.copy_from_slice(&block[8..]);
            }
        }
        let mut out = Vec::with_capacity(key_data.len() + 8);
        out.extend_from_slice(&check);
        out.extend(registers.iter().flatten());
        Ok(out)
    }

    /// Unwraps a key wrapped with [`Aes::key_wrap`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::InvalidDataLength`] unless `wrapped` is a whole
    /// number of 8-byte blocks and at least three;
    /// [`CryptoError::AuthenticationFailed`] when the check value does not
    /// come out, which means a wrong wrapping key or changed data.
    pub fn key_unwrap(&self, wrapped: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let (blocks, rest) = wrapped.as_chunks::<8>();
        if blocks.len() < 3 || !rest.is_empty() || wrapped.len() > KEY_DATA_MAX + 8 {
            return Err(CryptoError::InvalidDataLength);
        }
        let mut check = blocks[0];
        let mut registers: Vec<[u8; 8]> = blocks[1..].to_vec();
        let count = registers.len() as u64;
        for round in (0..6u64).rev() {
            for (index, register) in registers.iter_mut().enumerate().rev() {
                let step = count * round + index as u64 + 1;
                let mut block = [0u8; 16];
                for ((byte, value), mask) in block.iter_mut().zip(check).zip(step.to_be_bytes()) {
                    *byte = value ^ mask;
                }
                block[8..].copy_from_slice(register);
                self.decrypt_block(&mut block);
                check.copy_from_slice(&block[..8]);
                register.copy_from_slice(&block[8..]);
            }
        }
        if !constant_time_eq(&check, &CHECK) {
            return Err(CryptoError::AuthenticationFailed);
        }
        Ok(registers.into_iter().flatten().collect())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::test_util::hex;

    /// (wrapping key, key data, wrapped), RFC 3394 section 4.
    const VECTORS: &[[&str; 3]] = &[
        [
            "000102030405060708090A0B0C0D0E0F",
            "00112233445566778899AABBCCDDEEFF",
            "1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5",
        ],
        [
            "000102030405060708090A0B0C0D0E0F1011121314151617",
            "00112233445566778899AABBCCDDEEFF",
            "96778B25AE6CA435F92B5B97C050AED2468AB8A17AD84E5D",
        ],
        [
            "000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F",
            "00112233445566778899AABBCCDDEEFF",
            "64E8C3F9CE0F5BA263E9777905818A2A93C8191E7D6E8AE7",
        ],
        [
            "000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F",
            "00112233445566778899AABBCCDDEEFF0001020304050607",
            "A8F9BC1612C68B3FF6E6F4FBE30E71E4769C8B80A32CB8958CD5D17D6B254DA1",
        ],
        [
            "000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F",
            "00112233445566778899AABBCCDDEEFF000102030405060708090A0B0C0D0E0F",
            "28C9F404C4B810F4CBCCB35CFB87F8263F5786E2D80ED326CBC7F0E71A99F43BFB988B9B7A02DD21",
        ],
    ];

    #[test]
    fn rfc_3394_vectors() {
        for [kek, key, wrapped] in VECTORS {
            let (kek, key, wrapped) = (hex(kek), hex(key), hex(wrapped));
            for cipher in [Aes::new(&kek).unwrap(), Aes::new_soft(&kek).unwrap()] {
                assert_eq!(cipher.key_wrap(&key).unwrap(), wrapped);
                assert_eq!(cipher.key_unwrap(&wrapped).unwrap(), key);
            }
        }
    }

    #[test]
    fn wrong_key_changed_data_and_bad_lengths() {
        let cipher = Aes::new(&[1u8; 32]).unwrap();
        let wrapped = cipher.key_wrap(&[2u8; 32]).unwrap();
        assert_eq!(wrapped.len(), 40);
        let other = Aes::new(&[3u8; 32]).unwrap();
        assert_eq!(
            other.key_unwrap(&wrapped),
            Err(CryptoError::AuthenticationFailed)
        );
        for index in 0..wrapped.len() {
            let mut changed = wrapped.clone();
            changed[index] ^= 0x80;
            assert_eq!(
                cipher.key_unwrap(&changed),
                Err(CryptoError::AuthenticationFailed)
            );
        }
        for length in [0, 8, 15, 17] {
            assert_eq!(
                cipher.key_wrap(&vec![0; length]),
                Err(CryptoError::InvalidDataLength)
            );
        }
        for length in [0, 16, 23, 25] {
            assert_eq!(
                cipher.key_unwrap(&vec![0; length]),
                Err(CryptoError::InvalidDataLength)
            );
        }
    }
}
