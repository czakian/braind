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
