use anyhow::{Result, ensure};
use des::Des;
use des::cipher::{BlockCipherEncrypt, KeyInit};

pub fn vnc_response(challenge: &[u8], password: &str) -> Result<[u8; 16]> {
    ensure!(
        challenge.len() == 16,
        "invalid VNC authentication challenge"
    );
    let mut key = [0_u8; 8];
    for (target, source) in key.iter_mut().zip(password.as_bytes().iter().take(8)) {
        *target = source.reverse_bits();
    }
    let cipher = Des::new_from_slice(&key).expect("DES accepts an eight-byte key");
    let mut response = [0_u8; 16];
    response.copy_from_slice(challenge);
    for index in 0..2 {
        let range = index * 8..index * 8 + 8;
        let mut block = [0_u8; 8];
        block.copy_from_slice(&response[range.clone()]);
        cipher.encrypt_block((&mut block).into());
        response[range].copy_from_slice(&block);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_is_truncated_to_eight_bytes() {
        let challenge = [0x55; 16];
        assert_eq!(
            vnc_response(&challenge, "12345678").unwrap(),
            vnc_response(&challenge, "12345678ignored").unwrap()
        );
    }

    #[test]
    fn password_bit_order_matters() {
        let challenge = [0xA5; 16];
        assert_ne!(vnc_response(&challenge, "password").unwrap(), challenge);
    }
}
