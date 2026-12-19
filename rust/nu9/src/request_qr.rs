//! Public payment requests use the same fountain as Keystone (`ur:bytes`,
//! CBOR byte string, 140-byte source fragments).
use anyhow::{Result, anyhow, ensure};

pub fn encode_bytes(raw: &[u8], fragment_length: usize) -> Result<Vec<String>> {
    ensure!(fragment_length > 0 && !raw.is_empty());
    let mut cbor = Vec::new();
    minicbor::Encoder::new(&mut cbor).bytes(raw)?;
    let mut encoder = ur::Encoder::new(&cbor, fragment_length, "bytes")
        .map_err(|e| anyhow!("request encoder: {e}"))?;
    let count = encoder.fragment_count();
    ensure!(count > 1, "expected a multipart payment request");
    (0..count)
        .map(|_| {
            encoder
                .next_part()
                .map(|p| p.to_ascii_uppercase())
                .map_err(|e| anyhow!("request frame: {e}"))
        })
        .collect()
}

pub fn encode(uri: &str, fragment_length: usize) -> Result<Vec<String>> {
    ensure!(!uri.is_empty());
    encode_bytes(uri.as_bytes(), fragment_length)
}

pub fn decode_bytes(parts: &[String]) -> Result<Vec<u8>> {
    let mut fountain = ur::Decoder::default();
    for frame in parts {
        let value = frame.to_ascii_lowercase();
        ensure!(value.starts_with("ur:bytes/"), "wrong registry type");
        fountain
            .receive(&value)
            .map_err(|e| anyhow!("request part: {e}"))?;
    }
    let cbor = fountain
        .message()
        .map_err(|e| anyhow!("request fountain: {e}"))?
        .ok_or_else(|| anyhow!("incomplete request"))?;
    let mut decoder = minicbor::Decoder::new(&cbor);
    let bytes = decoder.bytes()?;
    ensure!(decoder.position() == cbor.len(), "extra data after request");
    Ok(bytes.to_vec())
}

pub fn decode(parts: &[String]) -> Result<Vec<u8>> {
    let bytes = decode_bytes(parts)?;
    std::str::from_utf8(&bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_bytes_at_every_join_position_for_uri() {
        let uri = format!(
            "zcash:uregtest1CaseMatters?req-pqek={}aZ9_-",
            "K".repeat(1650)
        );
        let mut parts = encode(&uri, 140).unwrap();
        assert_eq!(parts.len(), 13);
        for (index, part) in parts.iter().enumerate() {
            assert!(part.starts_with(&format!("UR:BYTES/{}-13/", index + 1)));
            assert_eq!(part, &part.to_ascii_uppercase());
            assert!(part.len() <= 419, "exceeds level M v12 alphanumeric");
        }
        for _ in 0..parts.len() {
            parts.rotate_left(1);
            assert_eq!(decode(&parts).unwrap(), uri.as_bytes());
        }
    }

    #[test]
    fn exact_part_count_for_raw_1228b_hybrid_receiver() {
        let mut raw = vec![0x01u8];
        raw.extend_from_slice(&[0x42u8; 43]);
        raw.extend_from_slice(&[0x5au8; 1_184]);
        assert_eq!(raw.len(), 1_228);
        let mut parts = encode_bytes(&raw, 140).unwrap();
        assert_eq!(parts.len(), 9);
        for _ in 0..parts.len() {
            parts.rotate_left(1);
            assert_eq!(decode_bytes(&parts).unwrap(), raw);
        }
    }

    #[test]
    fn refuses_missing_corrupt_and_wrong_type() {
        let mut parts = encode(&"test".repeat(420), 140).unwrap();
        assert!(decode(&parts[1..]).is_err());
        let original = parts[0].clone();
        parts[0] = original.replace("BYTES", "ZCASH-PCZT");
        assert!(decode(&parts).is_err());
        parts[0] = original;
        parts[0].pop();
        assert!(decode(&parts).is_err());
    }
}
