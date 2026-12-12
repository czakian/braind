//! The stored form of a ColBERT token matrix: little-endian f16 rows
//! (halves the footprint; MaxSim delta is negligible — DESIGN-v1 §12).
//! ONE encoder and ONE decoder, so every bridge stores and reads the same
//! bytes.

use crate::{EmbedError, Result, TokenMatrix};

pub fn colbert_to_f16_bytes(m: &TokenMatrix) -> Vec<u8> {
    let mut out = Vec::with_capacity(m.data.len() * 2);
    for &x in &m.data {
        out.extend_from_slice(&half::f16::from_f32(x).to_le_bytes());
    }
    out
}

/// Decode the stored column back into a token matrix. `tokens` comes from
/// the stored row; the dimension falls out of the byte length. An empty
/// blob with zero tokens is a VALID empty matrix (scores 0 under MaxSim);
/// any other inconsistent shape is a corrupted row.
pub fn colbert_from_f16_bytes(bytes: &[u8], tokens: usize) -> Result<TokenMatrix> {
    if bytes.is_empty() && tokens == 0 {
        return Ok(TokenMatrix {
            dim: 0,
            data: vec![],
        });
    }
    if !bytes.len().is_multiple_of(2) {
        return Err(EmbedError::Backend("colbert blob has odd length".into()));
    }
    let n = bytes.len() / 2;
    if tokens == 0 || n == 0 || !n.is_multiple_of(tokens) {
        return Err(EmbedError::Backend(format!(
            "colbert blob of {n} values does not divide into {tokens} token rows"
        )));
    }
    let data: Vec<f32> = bytes
        .chunks_exact(2)
        .map(|b| half::f16::from_le_bytes([b[0], b[1]]).to_f32())
        .collect();
    Ok(TokenMatrix {
        dim: n / tokens,
        data,
    })
}

/// M8 compression spike (NOT the stored format): per-matrix int8
/// scalar quantisation in the spirit of ColBERTv2 residual compression.
/// Layout: 4-byte LE f32 scale (= max_abs/127) followed by one i8 per
/// value. Roughly half the f16 bytes; adoption requires the measured
/// MaxSim drift bound in the M8 evidence and a stored-format version
/// bump + migration, which this spike deliberately does not do.
pub fn colbert_to_i8_bytes(m: &TokenMatrix) -> Vec<u8> {
    let max_abs = m.data.iter().fold(0.0f32, |a, &x| a.max(x.abs()));
    let scale = if max_abs.is_finite() && max_abs > 0.0 {
        max_abs / 127.0
    } else {
        0.0
    };
    let mut out = Vec::with_capacity(4 + m.data.len());
    out.extend_from_slice(&scale.to_le_bytes());
    for &x in &m.data {
        let q = if scale > 0.0 && x.is_finite() {
            (x / scale).round().clamp(-127.0, 127.0) as i8
        } else {
            0
        };
        out.push(q as u8);
    }
    out
}

/// Inverse of [`colbert_to_i8_bytes`]; shape rules mirror the f16 codec.
pub fn colbert_from_i8_bytes(bytes: &[u8], tokens: usize) -> Result<TokenMatrix> {
    if bytes.len() == 4 && tokens == 0 {
        return Ok(TokenMatrix {
            dim: 0,
            data: vec![],
        });
    }
    if bytes.len() < 4 {
        return Err(EmbedError::Backend("colbert i8 blob too short".into()));
    }
    let scale = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if !scale.is_finite() || scale < 0.0 {
        return Err(EmbedError::Backend(format!(
            "colbert i8 blob has invalid scale {scale}"
        )));
    }
    let n = bytes.len() - 4;
    if tokens == 0 || n == 0 || !n.is_multiple_of(tokens) {
        return Err(EmbedError::Backend(format!(
            "colbert i8 blob of {n} values does not divide into {tokens} token rows"
        )));
    }
    let data: Vec<f32> = bytes[4..]
        .iter()
        .map(|&b| (b as i8) as f32 * scale)
        .collect();
    Ok(TokenMatrix {
        dim: n / tokens,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NaiveMaxSim, Reranker};

    #[test]
    fn f16_roundtrip_preserves_shape_and_approximate_values() {
        let m = TokenMatrix {
            dim: 3,
            data: vec![0.1, -0.2, 0.3, 1.0, 0.0, -1.0],
        };
        let bytes = colbert_to_f16_bytes(&m);
        assert_eq!(bytes.len(), 12);
        let back = colbert_from_f16_bytes(&bytes, 2).unwrap();
        assert_eq!((back.dim, back.tokens()), (3, 2));
        for (a, b) in m.data.iter().zip(&back.data) {
            assert!((a - b).abs() < 1e-3, "{a} vs {b}");
        }
    }

    // M8 spike: i8 halves bytes vs f16 and MaxSim drift stays within
    // the stated bound (max 2% relative on this deterministic matrix).
    #[test]
    fn i8_spike_halves_bytes_with_bounded_maxsim_drift() {
        let m = TokenMatrix {
            dim: 4,
            data: vec![
                0.9, -0.1, 0.3, 0.05, -0.7, 0.8, 0.02, -0.4, 0.11, 0.6, -0.55, 0.25,
            ],
        };
        let f16 = colbert_to_f16_bytes(&m);
        let i8b = colbert_to_i8_bytes(&m);
        assert!(
            i8b.len() * 2 <= f16.len() + 8,
            "i8 {} vs f16 {}",
            i8b.len(),
            f16.len()
        );
        let back = colbert_from_i8_bytes(&i8b, 3).unwrap();
        assert_eq!((back.dim, back.tokens()), (4, 3));
        let q = TokenMatrix {
            dim: 4,
            data: vec![1.0, 0.5, -0.25, 0.75, 0.1, -0.9, 0.4, 0.2],
        };
        let exact = NaiveMaxSim.maxsim(&q, &[&m])[0];
        let drifted = NaiveMaxSim.maxsim(&q, &[&back])[0];
        assert!(
            (exact - drifted).abs() <= 0.02 * exact.abs().max(1.0),
            "exact {exact} i8 {drifted}"
        );
        assert!(colbert_from_i8_bytes(&[0, 0], 1).is_err());
        assert!(colbert_from_i8_bytes(&i8b, 5).is_err());
        // Non-finite / negative scales refuse, never decode to garbage.
        let mut bad = i8b.clone();
        bad[0..4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(colbert_from_i8_bytes(&bad, 3).is_err());
        bad[0..4].copy_from_slice(&(-1.0f32).to_le_bytes());
        assert!(colbert_from_i8_bytes(&bad, 3).is_err());
        let empty = colbert_from_i8_bytes(
            &colbert_to_i8_bytes(&TokenMatrix {
                dim: 0,
                data: vec![],
            }),
            0,
        )
        .unwrap();
        assert_eq!(empty.tokens(), 0);
    }

    #[test]
    fn empty_blob_decodes_to_a_zero_scoring_matrix_and_corrupt_shapes_refuse() {
        let m = colbert_from_f16_bytes(&[], 0).unwrap();
        assert_eq!((m.dim, m.tokens()), (0, 0));
        let q = TokenMatrix {
            dim: 2,
            data: vec![1.0, 0.0, 0.0, 1.0],
        };
        assert_eq!(NaiveMaxSim.maxsim(&q, &[&m]), vec![0.0]);
        assert!(colbert_from_f16_bytes(&[0, 0], 0).is_err());
        assert!(colbert_from_f16_bytes(&[], 3).is_err());
        assert!(colbert_from_f16_bytes(&[0], 1).is_err());
        assert!(colbert_from_f16_bytes(&[0, 0, 0, 0, 0, 0], 4).is_err());
    }
}
