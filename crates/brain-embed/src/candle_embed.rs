//! Real encoders on candle (PLAN 2.2–2.3): bge-m3 dense (§5.1) +
//! answerai-colbert-small late-interaction (§5.3), downloaded from
//! HuggingFace with pinned revisions (supply-chain hygiene, §13.2).
//!
//! Model load failure is a hard error (§5.1: one geometry or none): the
//! daemon's open path propagates it and refuses to serve rather than fall
//! back to a different geometry.
//!
//! Model configs are hardcoded to match the pinned revisions (§5.1, §13.2).
//! The integration tests catch any mismatch at load time; since safetensors
//! loading is dimension-checked, a wrong config blows up loudly rather than
//! silently producing wrong-geometry vectors.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use candle_core::{DType, Device, Tensor};
use candle_nn::{Activation, VarBuilder};
use candle_transformers::models::{bert, xlm_roberta};
use hf_hub::{api::sync::ApiBuilder, Repo, RepoType};
use tokenizers::{PaddingParams, PaddingStrategy, Tokenizer, TruncationParams};
use tracing::{debug, info, warn};

use crate::{EmbedError, Embedder, LateInteractionEncoder, ModelId, Result, TokenMatrix};

/// Pinned model identities (§5.1): brains record what produced their
/// vectors; bump these deliberately, never implicitly.
pub const BGE_M3_REPO: &str = "BAAI/bge-m3";
pub const BGE_M3_REVISION: &str = "5617a9f61b028005a4858fdac845db406aefb181";
pub const BGE_M3_DIM: usize = 1024;
pub const COLBERT_REPO: &str = "answerdotai/answerai-colbert-small-v1";
pub const COLBERT_REVISION: &str = "c72aa89bc61afdd85373643f3a1a75b2aad6e0fe";
pub const COLBERT_DIM: usize = 96;

/// Hidden size for answerai-colbert-small-v1 (small BERT).
const COLBERT_HIDDEN: usize = 384;

/// Sub-batch size for micro-batching within embed_docs/encode_docs (§5.2).
const MICRO_BATCH: usize = 16;

pub struct CandleModels {
    pub embedder: Arc<dyn Embedder>,
    pub encoder: Arc<dyn LateInteractionEncoder>,
}

// ── Pinned model configs (§5.1, §13.2) ───────────────────────────────────────
// Hardcoded to the pinned revisions — avoids a JSON parser dep. The safetensors
// loader validates tensor shapes, so any mismatch will error loudly on load.

fn bge_m3_config() -> xlm_roberta::Config {
    // BAAI/bge-m3 @ 5617a9f: XLM-RoBERTa-XL (1024-dim, 24L, 16H)
    xlm_roberta::Config {
        hidden_size: 1024,
        layer_norm_eps: 1e-5,
        attention_probs_dropout_prob: 0.1,
        hidden_dropout_prob: 0.1,
        num_attention_heads: 16,
        position_embedding_type: "absolute".to_string(),
        intermediate_size: 4096,
        hidden_act: Activation::Gelu,
        num_hidden_layers: 24,
        vocab_size: 250002,
        max_position_embeddings: 8194,
        type_vocab_size: 1,
        pad_token_id: 1,
    }
}

fn colbert_config() -> bert::Config {
    // answerdotai/answerai-colbert-small-v1 @ c72aa89: small BERT (384-dim, 6L)
    bert::Config {
        vocab_size: 30522,
        hidden_size: COLBERT_HIDDEN,
        num_hidden_layers: 6,
        num_attention_heads: 12,
        intermediate_size: 1536,
        hidden_act: bert::HiddenAct::Gelu,
        hidden_dropout_prob: 0.1,
        max_position_embeddings: 512,
        type_vocab_size: 2,
        initializer_range: 0.02,
        layer_norm_eps: 1e-12,
        pad_token_id: 0,
        position_embedding_type: bert::PositionEmbeddingType::Absolute,
        use_cache: true,
        classifier_dropout: None,
        model_type: Some("bert".to_string()),
    }
}

// ── Device helpers ────────────────────────────────────────────────────────────

fn parse_device(spec: Option<&str>) -> Result<Device> {
    match spec {
        None | Some("cpu") => Ok(Device::Cpu),
        Some(s) if s.starts_with("cuda:") => {
            #[cfg(feature = "cuda")]
            {
                let n: usize = s[5..]
                    .parse()
                    .map_err(|_| EmbedError::Backend(format!("bad cuda spec: {s}")))?;
                Device::new_cuda(n).map_err(|e| EmbedError::ModelUnavailable(e.to_string()))
            }
            #[cfg(not(feature = "cuda"))]
            {
                let _ = s;
                Err(EmbedError::ModelUnavailable(
                    "built without cuda feature".into(),
                ))
            }
        }
        Some(s) => Err(EmbedError::Backend(format!("unknown device spec: {s}"))),
    }
}

// ── HF download helpers ───────────────────────────────────────────────────────

enum ModelFormat {
    Safetensors,
    // bge-m3 at the pinned revision only has pytorch_model.bin (safetensors was
    // deleted in an earlier commit). Fall back to PyTorch pickle format.
    PytorchBin,
}

struct ModelFiles {
    tokenizer: PathBuf,
    model: PathBuf,
    format: ModelFormat,
}

fn download_model(cache_dir: &Path, repo_id: &str, revision: &str) -> Result<ModelFiles> {
    let api = ApiBuilder::new()
        .with_cache_dir(cache_dir.to_path_buf())
        .with_progress(true)
        .build()
        .map_err(|e| EmbedError::ModelUnavailable(format!("hf-hub build: {e}")))?;

    let repo = api.repo(Repo::with_revision(
        repo_id.to_string(),
        RepoType::Model,
        revision.to_string(),
    ));

    info!(repo = repo_id, revision, "downloading model files");

    let tokenizer = repo
        .get("tokenizer.json")
        .map_err(|e| EmbedError::ModelUnavailable(format!("{repo_id} tokenizer.json: {e}")))?;

    // Try safetensors first; fall back to PyTorch binary (bge-m3 pinned revision).
    let (model, format) = match repo.get("model.safetensors") {
        Ok(p) => {
            info!(repo = repo_id, "using model.safetensors");
            (p, ModelFormat::Safetensors)
        }
        Err(e) => {
            // Name the error: a transient network failure is otherwise
            // indistinguishable from genuine absence, and the fallback
            // unpickles a different artifact of the same revision.
            tracing::warn!(
                repo = repo_id,
                "model.safetensors unavailable ({e}), trying pytorch_model.bin"
            );
            let p = repo.get("pytorch_model.bin").map_err(|e| {
                EmbedError::ModelUnavailable(format!("{repo_id} model weights: {e}"))
            })?;
            info!(repo = repo_id, "using pytorch_model.bin");
            (p, ModelFormat::PytorchBin)
        }
    };

    info!(repo = repo_id, "model files ready");
    Ok(ModelFiles {
        tokenizer,
        model,
        format,
    })
}

/// Build a VarBuilder from model weights, handling both safetensors and PyTorch
/// pickle (.bin) formats.
fn make_var_builder(files: &ModelFiles, device: &Device) -> Result<VarBuilder<'static>> {
    match files.format {
        ModelFormat::Safetensors => unsafe {
            VarBuilder::from_mmaped_safetensors(&[&files.model], DType::F32, device)
                .map_err(|e| EmbedError::ModelUnavailable(format!("safetensors mmap: {e}")))
        },
        ModelFormat::PytorchBin => {
            let tensors = candle_core::pickle::read_all(&files.model)
                .map_err(|e| EmbedError::ModelUnavailable(format!("pytorch bin read: {e}")))?;
            let map: std::collections::HashMap<String, Tensor> = tensors.into_iter().collect();
            Ok(VarBuilder::from_tensors(map, DType::F32, device))
        }
    }
}

/// List top-level key prefixes from a model file (either format).
fn key_prefixes_from_files(files: &ModelFiles) -> Vec<String> {
    let names: Vec<String> = match files.format {
        ModelFormat::Safetensors => {
            match unsafe { candle_core::safetensors::MmapedSafetensors::new(&files.model) } {
                Ok(st) => st.tensors().into_iter().map(|(n, _)| n).collect(),
                Err(e) => {
                    warn!("safetensors inspect: {e}");
                    vec![]
                }
            }
        }
        ModelFormat::PytorchBin => {
            // Use PthTensors to read names without loading tensor data.
            match candle_core::pickle::PthTensors::new(&files.model, None) {
                Ok(pt) => pt.tensor_infos().keys().cloned().collect(),
                Err(e) => {
                    warn!("pytorch bin inspect: {e}");
                    vec![]
                }
            }
        }
    };
    let mut prefixes: Vec<String> = names
        .iter()
        .filter_map(|n| n.split('.').next().map(|s| s.to_string()))
        .collect();
    prefixes.sort();
    prefixes.dedup();
    prefixes
}

// ── L2 normalization: the crate-shared helper (one zero-guard policy) ─────────

use crate::normalize as l2_normalize;

// ── Tokenizer helpers ─────────────────────────────────────────────────────────

/// Build a tokenizer with truncation at `max_len` and batch-longest padding.
fn make_tokenizer(path: &Path, max_len: usize) -> Result<Tokenizer> {
    let mut tok = Tokenizer::from_file(path)
        .map_err(|e| EmbedError::ModelUnavailable(format!("tokenizer load: {e}")))?;
    tok.with_truncation(Some(TruncationParams {
        max_length: max_len,
        ..Default::default()
    }))
    .map_err(|e| EmbedError::ModelUnavailable(format!("truncation setup: {e}")))?;
    tok.with_padding(Some(PaddingParams {
        strategy: PaddingStrategy::BatchLongest,
        ..Default::default()
    }));
    Ok(tok)
}

/// Tokenize a batch and return (input_ids, attention_mask, token_type_ids).
fn tokenize_batch(
    tok: &Tokenizer,
    texts: &[String],
    device: &Device,
) -> std::result::Result<(Tensor, Tensor, Tensor), candle_core::Error> {
    let encodings = tok
        .encode_batch(texts.to_vec(), true)
        .map_err(|e| candle_core::Error::Msg(format!("tokenize: {e}")))?;

    // Callers all guard emptiness today, but this is the one indexing on the
    // model input path — refuse explicitly rather than panic on a refactor.
    let batch = encodings.len();
    let Some(first) = encodings.first() else {
        return Err(candle_core::Error::Msg("tokenize: empty batch".into()));
    };
    let seq = first.get_ids().len();

    let mut ids = vec![0u32; batch * seq];
    let mut mask = vec![0u32; batch * seq];
    let mut ttype = vec![0u32; batch * seq];

    for (i, enc) in encodings.iter().enumerate() {
        let enc_ids = enc.get_ids();
        let enc_mask = enc.get_attention_mask();
        let enc_type = enc.get_type_ids();
        let offset = i * seq;
        ids[offset..offset + enc_ids.len()].copy_from_slice(enc_ids);
        mask[offset..offset + enc_mask.len()].copy_from_slice(enc_mask);
        ttype[offset..offset + enc_type.len()].copy_from_slice(enc_type);
    }

    let ids = Tensor::from_vec(ids, (batch, seq), device)?;
    let mask = Tensor::from_vec(mask, (batch, seq), device)?;
    let ttype = Tensor::from_vec(ttype, (batch, seq), device)?;
    Ok((ids, mask, ttype))
}

// ── bge-m3 (XLM-RoBERTa dense embedder) ─────────────────────────────────────

struct BgeM3Inner {
    model: xlm_roberta::XLMRobertaModel,
    tokenizer: Tokenizer,
    device: Device,
}

impl BgeM3Inner {
    fn embed_batch_sync(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let mut out = Vec::with_capacity(texts.len());
        // Chunks are ~300 tokens by design (§5.1); 512 is the hard truncation limit.
        for chunk in texts.chunks(MICRO_BATCH) {
            let (ids, mask, ttype) = tokenize_batch(&self.tokenizer, chunk, &self.device)
                .map_err(|e| EmbedError::Backend(format!("bge-m3 tokenize: {e}")))?;

            // forward: [batch, seq, 1024]
            let hidden = self
                .model
                .forward(&ids, &mask, &ttype, None, None, None)
                .map_err(|e| EmbedError::Backend(format!("bge-m3 forward: {e}")))?;

            // Dense = CLS token (index 0), last hidden state
            let cls = hidden
                .get_on_dim(1, 0)
                .map_err(|e| EmbedError::Backend(format!("bge-m3 cls: {e}")))?;

            let rows: Vec<Vec<f32>> = cls
                .to_dtype(DType::F32)
                .and_then(|t| t.to_vec2())
                .map_err(|e| EmbedError::Backend(format!("bge-m3 to_vec2: {e}")))?;

            for mut row in rows {
                l2_normalize(&mut row);
                out.push(row);
            }
        }
        Ok(out)
    }
}

pub struct BgeM3Embedder {
    queries: crate::query_cache::QueryCache<Vec<f32>>,
    inner: Arc<BgeM3Inner>,
    id: ModelId,
}

impl BgeM3Embedder {
    fn load_sync(files: ModelFiles, device: Device) -> Result<Self> {
        let prefixes = key_prefixes_from_files(&files);
        info!(prefixes = ?prefixes, "bge-m3 weight key prefixes");

        let has_roberta = prefixes.iter().any(|p| p == "roberta");
        let has_encoder = prefixes.iter().any(|p| p == "encoder");
        debug!(has_roberta, has_encoder, "bge-m3 key layout");

        let cfg = bge_m3_config();
        let vb = make_var_builder(&files, &device)?;

        // Prefer "roberta." prefix when present; fall back to root.
        let model_vb = if has_roberta { vb.pp("roberta") } else { vb };
        let model = xlm_roberta::XLMRobertaModel::new(&cfg, model_vb)
            .map_err(|e| EmbedError::ModelUnavailable(format!("bge-m3 model: {e}")))?;

        // 512-token truncation; ~300-token chunks are the design unit (§5.1).
        let tokenizer = make_tokenizer(&files.tokenizer, 512)?;

        let id = ModelId {
            model: BGE_M3_REPO.into(),
            revision: BGE_M3_REVISION.into(),
            dim: BGE_M3_DIM,
        };
        Ok(Self {
            inner: Arc::new(BgeM3Inner {
                model,
                tokenizer,
                device,
            }),
            id,
            queries: Default::default(),
        })
    }
}

#[async_trait]
impl Embedder for BgeM3Embedder {
    fn id(&self) -> &ModelId {
        &self.id
    }

    fn dim(&self) -> usize {
        BGE_M3_DIM
    }

    async fn embed_docs(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        if texts.iter().any(|t| t.trim().is_empty()) {
            return Err(EmbedError::Backend("empty text".into()));
        }
        let inner = Arc::clone(&self.inner);
        let texts_owned = texts.to_vec();
        tokio::task::spawn_blocking(move || inner.embed_batch_sync(&texts_owned))
            .await
            .map_err(|e| EmbedError::Backend(format!("spawn_blocking: {e}")))?
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        if text.trim().is_empty() {
            return Err(EmbedError::Backend("empty text".into()));
        }
        self.queries
            .get(text, async {
                let mut result = self.embed_docs(&[text.to_string()]).await?;
                result
                    .pop()
                    .ok_or_else(|| EmbedError::Backend("empty result".into()))
            })
            .await
    }
}

// ── answerai-colbert-small-v1 (ColBERT late-interaction) ─────────────────────

struct ColbertInner {
    model: bert::BertModel,
    /// Pre-transposed at load: [COLBERT_HIDDEN, COLBERT_DIM], contiguous —
    /// `project` runs per encode call and must not re-transpose each time.
    proj_weight_t: Tensor,
    proj_bias: Option<Tensor>,
    tokenizer: Tokenizer,
    device: Device,
    query_marker_id: u32,
    doc_marker_id: u32,
}

impl ColbertInner {
    fn encode_batch_sync(&self, texts: &[String], is_query: bool) -> Result<Vec<TokenMatrix>> {
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(MICRO_BATCH) {
            let mats = self.encode_chunk(chunk, is_query)?;
            out.extend(mats);
        }
        Ok(out)
    }

    fn encode_chunk(&self, texts: &[String], is_query: bool) -> Result<Vec<TokenMatrix>> {
        let (ids, mask, ttype) = tokenize_batch(&self.tokenizer, texts, &self.device)
            .map_err(|e| EmbedError::Backend(format!("colbert tokenize: {e}")))?;

        // Insert marker token at position 1 (after [CLS]).
        let marker_id = if is_query {
            self.query_marker_id
        } else {
            self.doc_marker_id
        };
        let (ids, mask, _ttype) = self.insert_marker(ids, mask, ttype, marker_id)?;

        // BERT forward: [batch, seq+1, 384]
        let ttype_zeros = Tensor::zeros_like(&ids)
            .map_err(|e| EmbedError::Backend(format!("ttype zeros: {e}")))?;
        let hidden = self
            .model
            .forward(&ids, &ttype_zeros, Some(&mask))
            .map_err(|e| EmbedError::Backend(format!("colbert forward: {e}")))?;

        // Linear projection: [batch, seq, 96]
        let projected = self.project(&hidden)?;

        let batch = texts.len();
        let seq_len = ids
            .dim(1)
            .map_err(|e| EmbedError::Backend(format!("dim: {e}")))?;

        let proj_rows: Vec<Vec<f32>> = projected
            .to_dtype(DType::F32)
            .and_then(|t| t.reshape((batch * seq_len, COLBERT_DIM)))
            .and_then(|t| t.to_vec2())
            .map_err(|e| EmbedError::Backend(format!("colbert proj: {e}")))?;

        let mask_rows: Vec<Vec<u32>> = mask
            .to_vec2()
            .map_err(|e| EmbedError::Backend(format!("mask: {e}")))?;

        let mut out = Vec::with_capacity(batch);
        for (i, mask_row) in mask_rows.iter().enumerate() {
            let row_base = i * seq_len;
            let mut token_data: Vec<f32> = Vec::with_capacity(seq_len * COLBERT_DIM);
            // Padding rows are dropped via the attention mask. Punctuation-only
            // doc tokens are kept in v0 (ColBERT filters them; needs per-token
            // vocab inspection — deferred, §5.3).
            for (j, &m) in mask_row.iter().enumerate() {
                if m == 0 {
                    continue; // padding token
                }
                let mut row = proj_rows[row_base + j].clone();
                l2_normalize(&mut row);
                token_data.extend(row);
            }
            out.push(TokenMatrix {
                dim: COLBERT_DIM,
                data: token_data,
            });
        }
        Ok(out)
    }

    /// Insert `marker_id` at position 1 (after [CLS]), ColBERT convention (§5.3).
    /// The tokenizer truncates at 511, so seq+1 never exceeds BERT's 512 limit.
    fn insert_marker(
        &self,
        ids: Tensor,
        mask: Tensor,
        _ttype: Tensor,
        marker_id: u32,
    ) -> Result<(Tensor, Tensor, Tensor)> {
        let (batch, seq) = ids
            .dims2()
            .map_err(|e| EmbedError::Backend(format!("dims2: {e}")))?;

        let new_seq = seq + 1;

        let ids_flat: Vec<u32> = ids
            .to_vec2()
            .map_err(|e| EmbedError::Backend(format!("ids to_vec2: {e}")))?
            .into_iter()
            .flatten()
            .collect();
        let mask_flat: Vec<u32> = mask
            .to_vec2()
            .map_err(|e| EmbedError::Backend(format!("mask to_vec2: {e}")))?
            .into_iter()
            .flatten()
            .collect();

        let mut new_ids = vec![0u32; batch * new_seq];
        let mut new_mask = vec![0u32; batch * new_seq];

        for i in 0..batch {
            let src = i * seq;
            let dst = i * new_seq;
            // [CLS]
            new_ids[dst] = ids_flat[src];
            new_mask[dst] = mask_flat[src];
            // marker
            new_ids[dst + 1] = marker_id;
            new_mask[dst + 1] = 1;
            // all original tokens after [CLS] — nothing is dropped; the
            // tokenizer's 511 cap already reserved the marker's slot
            let copy_len = seq - 1;
            for j in 0..copy_len {
                new_ids[dst + 2 + j] = ids_flat[src + 1 + j];
                new_mask[dst + 2 + j] = mask_flat[src + 1 + j];
            }
        }

        let ids = Tensor::from_vec(new_ids, (batch, new_seq), &self.device)
            .map_err(|e| EmbedError::Backend(format!("marker ids: {e}")))?;
        let mask = Tensor::from_vec(new_mask, (batch, new_seq), &self.device)
            .map_err(|e| EmbedError::Backend(format!("marker mask: {e}")))?;
        let ttype = Tensor::zeros((batch, new_seq), DType::U32, &self.device)
            .map_err(|e| EmbedError::Backend(format!("marker ttype: {e}")))?;
        Ok((ids, mask, ttype))
    }

    /// Linear projection: [B, S, 384] → [B, S, 96].
    fn project(&self, hidden: &Tensor) -> Result<Tensor> {
        let proj = hidden
            .broadcast_matmul(&self.proj_weight_t)
            .map_err(|e| EmbedError::Backend(format!("proj matmul: {e}")))?;

        if let Some(bias) = &self.proj_bias {
            proj.broadcast_add(bias)
                .map_err(|e| EmbedError::Backend(format!("proj bias: {e}")))
        } else {
            Ok(proj)
        }
    }
}

pub struct ColbertEncoder {
    queries: crate::query_cache::QueryCache<TokenMatrix>,
    inner: Arc<ColbertInner>,
    id: ModelId,
}

impl ColbertEncoder {
    fn load_sync(files: ModelFiles, device: Device) -> Result<Self> {
        let prefixes = key_prefixes_from_files(&files);
        info!(prefixes = ?prefixes, "colbert weight key prefixes");

        let cfg = colbert_config();
        let vb = make_var_builder(&files, &device)?;

        // BertModel::load tries "embeddings"/"encoder" first, then "{model_type}.embeddings" etc.
        let model = bert::BertModel::load(vb.clone(), &cfg)
            .map_err(|e| EmbedError::ModelUnavailable(format!("colbert bert: {e}")))?;

        // Linear projection layer (384→96). Inspect actual key names.
        let has_linear = prefixes.iter().any(|p| p == "linear");
        debug!(has_linear, "colbert: linear projection key search");

        let proj_weight_t = vb
            .get((COLBERT_DIM, COLBERT_HIDDEN), "linear.weight")
            .map_err(|e| EmbedError::ModelUnavailable(format!("colbert linear.weight: {e}")))?
            .t()
            .and_then(|t| t.contiguous())
            .map_err(|e| EmbedError::ModelUnavailable(format!("colbert linear.weight t: {e}")))?;
        let proj_bias = vb.get((COLBERT_DIM,), "linear.bias").ok();
        if proj_bias.is_some() {
            debug!("colbert: linear.bias present");
        }

        // Tokenizer with 511-token truncation (512 - 1 slot reserved for marker).
        let tokenizer = make_tokenizer(&files.tokenizer, 511)?;

        // ColBERT marker tokens: [unused0] = query marker, [unused1] = doc marker.
        // answerai-colbert follows the standard BERT unused-token convention.
        // A missing marker is a load error, never a hardcoded-id fallback:
        // ids 1/2 could encode arbitrary vocab entries on a future tokenizer
        // revision, silently degrading retrieval (§5.1: one geometry or none).
        let query_marker_id = tokenizer.token_to_id("[unused0]").ok_or_else(|| {
            EmbedError::ModelUnavailable("colbert tokenizer lacks [unused0] query marker".into())
        })?;
        let doc_marker_id = tokenizer.token_to_id("[unused1]").ok_or_else(|| {
            EmbedError::ModelUnavailable("colbert tokenizer lacks [unused1] doc marker".into())
        })?;
        info!(query_marker_id, doc_marker_id, "colbert marker token ids");
        // [MASK] query augmentation skipped in v0 (adds complexity, marginal recall gain).

        let id = ModelId {
            model: COLBERT_REPO.into(),
            revision: COLBERT_REVISION.into(),
            dim: COLBERT_DIM,
        };

        Ok(Self {
            inner: Arc::new(ColbertInner {
                model,
                proj_weight_t,
                proj_bias,
                tokenizer,
                device,
                query_marker_id,
                doc_marker_id,
            }),
            id,
            queries: Default::default(),
        })
    }
}

#[async_trait]
impl LateInteractionEncoder for ColbertEncoder {
    fn id(&self) -> &ModelId {
        &self.id
    }

    async fn encode_doc(&self, text: &str) -> Result<TokenMatrix> {
        if text.trim().is_empty() {
            return Err(EmbedError::Backend("empty text".into()));
        }
        let inner = Arc::clone(&self.inner);
        let text_owned = text.to_string();
        let mut result =
            tokio::task::spawn_blocking(move || inner.encode_batch_sync(&[text_owned], false))
                .await
                .map_err(|e| EmbedError::Backend(format!("spawn_blocking: {e}")))??;
        result
            .pop()
            .ok_or_else(|| EmbedError::Backend("empty result".into()))
    }

    async fn encode_query(&self, text: &str) -> Result<TokenMatrix> {
        if text.trim().is_empty() {
            return Err(EmbedError::Backend("empty text".into()));
        }
        self.queries
            .get(text, async {
                let inner = Arc::clone(&self.inner);
                let text_owned = text.to_string();
                let mut result = tokio::task::spawn_blocking(move || {
                    inner.encode_batch_sync(&[text_owned], true)
                })
                .await
                .map_err(|e| EmbedError::Backend(format!("spawn_blocking: {e}")))??;
                result
                    .pop()
                    .ok_or_else(|| EmbedError::Backend("empty result".into()))
            })
            .await
    }

    async fn encode_docs(&self, texts: &[String]) -> Result<Vec<TokenMatrix>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        if texts.iter().any(|t| t.trim().is_empty()) {
            return Err(EmbedError::Backend("empty text".into()));
        }
        let inner = Arc::clone(&self.inner);
        let texts_owned = texts.to_vec();
        tokio::task::spawn_blocking(move || inner.encode_batch_sync(&texts_owned, false))
            .await
            .map_err(|e| EmbedError::Backend(format!("spawn_blocking: {e}")))?
    }
}

// ── Entry point ───────────────────────────────────────────────────────────────

/// Load both encoders. `device`: None/"cpu" or "cuda:N" (needs the `cuda`
/// feature). Downloads into `cache_dir` on first use; offline after that.
pub async fn load(cache_dir: &Path, device: Option<&str>) -> Result<CandleModels> {
    let device = parse_device(device)?;
    let cache_dir = cache_dir.to_path_buf();
    let device2 = device.clone();

    // Downloads + model loads go into spawn_blocking so we never block the runtime.
    let (embedder_result, encoder_result) = tokio::join!(
        tokio::task::spawn_blocking({
            let cache_dir = cache_dir.clone();
            let device = device.clone();
            move || -> Result<BgeM3Embedder> {
                let files = download_model(&cache_dir, BGE_M3_REPO, BGE_M3_REVISION)?;
                BgeM3Embedder::load_sync(files, device)
            }
        }),
        tokio::task::spawn_blocking({
            let cache_dir = cache_dir.clone();
            move || -> Result<ColbertEncoder> {
                let files = download_model(&cache_dir, COLBERT_REPO, COLBERT_REVISION)?;
                ColbertEncoder::load_sync(files, device2)
            }
        })
    );

    let embedder = embedder_result
        .map_err(|e| EmbedError::ModelUnavailable(format!("bge-m3 join: {e}")))?
        .map_err(|e| EmbedError::ModelUnavailable(format!("bge-m3 load: {e}")))?;

    let encoder = encoder_result
        .map_err(|e| EmbedError::ModelUnavailable(format!("colbert join: {e}")))?
        .map_err(|e| EmbedError::ModelUnavailable(format!("colbert load: {e}")))?;

    Ok(CandleModels {
        embedder: Arc::new(embedder),
        encoder: Arc::new(encoder),
    })
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_spec_cpu() {
        assert!(matches!(parse_device(None), Ok(Device::Cpu)));
        assert!(matches!(parse_device(Some("cpu")), Ok(Device::Cpu)));
    }

    #[test]
    fn device_spec_cuda_no_feature() {
        let r = parse_device(Some("cuda:0"));
        #[cfg(not(feature = "cuda"))]
        assert!(
            matches!(r, Err(EmbedError::ModelUnavailable(_))),
            "expected ModelUnavailable without cuda feature, got {r:?}"
        );
        // With cuda feature the outcome depends on hardware; just don't panic.
        #[cfg(feature = "cuda")]
        let _ = r;
    }

    #[test]
    fn device_spec_unknown() {
        assert!(matches!(
            parse_device(Some("tpu:0")),
            Err(EmbedError::Backend(_))
        ));
    }

    #[test]
    fn l2_normalize_unit() {
        let mut v = vec![3.0f32, 4.0];
        l2_normalize(&mut v);
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-6, "norm={norm}");
    }

    #[test]
    fn l2_normalize_zero_vec() {
        let mut v = vec![0.0f32, 0.0, 0.0];
        l2_normalize(&mut v); // must not panic
        assert_eq!(v, vec![0.0, 0.0, 0.0]);
    }

    #[test]
    fn sub_batch_math() {
        let items: Vec<usize> = (0..17).collect();
        let chunks: Vec<&[usize]> = items.chunks(MICRO_BATCH).collect();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 16);
        assert_eq!(chunks[1].len(), 1);
    }

    // ── Integration tests (require model download, ~2.3 GB) ──────────────────

    fn cache_dir() -> PathBuf {
        PathBuf::from("/home/czakian/.braind/models")
    }

    #[tokio::test]
    #[ignore]
    async fn load_and_dims() {
        std::fs::create_dir_all(cache_dir()).unwrap();
        let models = load(&cache_dir(), None).await.expect("load failed");
        assert_eq!(models.embedder.dim(), BGE_M3_DIM);
        assert_eq!(models.encoder.id().dim, COLBERT_DIM);
        println!("bge-m3 id: {:?}", models.embedder.id());
        println!("colbert id: {:?}", models.encoder.id());
    }

    #[tokio::test]
    #[ignore]
    async fn determinism() {
        std::fs::create_dir_all(cache_dir()).unwrap();
        let models = load(&cache_dir(), None).await.expect("load failed");

        let text = "how do I fix a tokio deadlock";
        let v1 = models.embedder.embed_query(text).await.unwrap();
        let v2 = models.embedder.embed_query(text).await.unwrap();
        assert_eq!(v1.len(), BGE_M3_DIM, "dense dim");
        assert_eq!(v1, v2, "dense must be deterministic");

        let m1 = models.encoder.encode_query(text).await.unwrap();
        let m2 = models.encoder.encode_query(text).await.unwrap();
        assert_eq!(m1.dim, COLBERT_DIM);
        assert_eq!(m1, m2, "token matrix must be deterministic");
    }

    #[tokio::test]
    #[ignore]
    async fn semantic_sanity() {
        use crate::{NaiveMaxSim, Reranker};

        std::fs::create_dir_all(cache_dir()).unwrap();
        let models = load(&cache_dir(), None).await.expect("load failed");

        let q = "how do I fix a tokio deadlock";
        let related = "debugging async rust hangs";
        let unrelated = "baking sourdough bread";

        // Dense cosine similarity.
        let vq = models.embedder.embed_query(q).await.unwrap();
        let vr = models.embedder.embed_query(related).await.unwrap();
        let vu = models.embedder.embed_query(unrelated).await.unwrap();
        let cos = |a: &[f32], b: &[f32]| -> f32 { a.iter().zip(b).map(|(x, y)| x * y).sum() };
        let sim_r = cos(&vq, &vr);
        let sim_u = cos(&vq, &vu);
        println!("dense: related={sim_r:.4} unrelated={sim_u:.4}");
        assert!(sim_r > sim_u, "dense: related must score higher");

        // ColBERT NaiveMaxSim.
        let mq = models.encoder.encode_query(q).await.unwrap();
        let mr = models.encoder.encode_doc(related).await.unwrap();
        let mu = models.encoder.encode_doc(unrelated).await.unwrap();
        let scores = NaiveMaxSim.maxsim(&mq, &[&mr, &mu]);
        println!(
            "colbert: related={:.4} unrelated={:.4}",
            scores[0], scores[1]
        );
        assert!(scores[0] > scores[1], "colbert: related must rank higher");
    }

    #[tokio::test]
    #[ignore]
    async fn batch_equivalence() {
        std::fs::create_dir_all(cache_dir()).unwrap();
        let models = load(&cache_dir(), None).await.expect("load failed");

        let a = "how do I fix a tokio deadlock".to_string();
        let b = "baking sourdough bread".to_string();

        // Dense: embed_docs([a,b]) rows == embed_query(a) / embed_query(b).
        let batch = models
            .embedder
            .embed_docs(&[a.clone(), b.clone()])
            .await
            .unwrap();
        let va = models.embedder.embed_query(&a).await.unwrap();
        let vb_vec = models.embedder.embed_query(&b).await.unwrap();

        let max_diff = |x: &[f32], y: &[f32]| {
            x.iter()
                .zip(y)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max)
        };
        println!(
            "dense batch diff: a={} b={}",
            max_diff(&batch[0], &va),
            max_diff(&batch[1], &vb_vec)
        );
        assert!(max_diff(&batch[0], &va) < 1e-4, "batch[0] vs embed_query");
        assert!(
            max_diff(&batch[1], &vb_vec) < 1e-4,
            "batch[1] vs embed_query"
        );

        // ColBERT: encode_docs([a,b]) == individual encode_doc (per-sample padding must not change results).
        let batch_mats = models
            .encoder
            .encode_docs(&[a.clone(), b.clone()])
            .await
            .unwrap();
        let ma = models.encoder.encode_doc(&a).await.unwrap();
        let mb = models.encoder.encode_doc(&b).await.unwrap();

        assert_eq!(batch_mats[0].tokens(), ma.tokens(), "token count a");
        assert_eq!(batch_mats[1].tokens(), mb.tokens(), "token count b");
        let max_diff_tm = |x: &TokenMatrix, y: &TokenMatrix| {
            x.data
                .iter()
                .zip(&y.data)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max)
        };
        println!(
            "colbert batch diff: a={} b={}",
            max_diff_tm(&batch_mats[0], &ma),
            max_diff_tm(&batch_mats[1], &mb)
        );
        assert!(
            max_diff_tm(&batch_mats[0], &ma) < 1e-4,
            "colbert batch[0] vs encode_doc"
        );
        assert!(
            max_diff_tm(&batch_mats[1], &mb) < 1e-4,
            "colbert batch[1] vs encode_doc"
        );
    }

    /// Smoke benchmark: one micro-batch (16 docs) through both encoders.
    #[tokio::test]
    #[ignore]
    async fn batch16_timing() {
        std::fs::create_dir_all(cache_dir()).unwrap();
        let device = std::env::var("BRAIND_TEST_DEVICE").ok();
        let t0 = std::time::Instant::now();
        let models = load(&cache_dir(), device.as_deref())
            .await
            .expect("load failed");
        println!("model load: {:?}", t0.elapsed());

        let docs: Vec<String> = (0..16)
            .map(|i| format!("chunk {i}: tokio spawn_blocking moves cpu-bound work off the async runtime so reactor threads keep polling"))
            .collect();

        let t1 = std::time::Instant::now();
        let dense = models.embedder.embed_docs(&docs).await.unwrap();
        println!("dense batch-16: {:?}", t1.elapsed());
        assert_eq!(dense.len(), 16);

        let t2 = std::time::Instant::now();
        let mats = models.encoder.encode_docs(&docs).await.unwrap();
        println!("colbert batch-16: {:?}", t2.elapsed());
        assert_eq!(mats.len(), 16);
    }

    #[cfg(feature = "cuda")]
    #[tokio::test]
    #[ignore]
    async fn semantic_sanity_cuda() {
        use crate::{NaiveMaxSim, Reranker};

        std::fs::create_dir_all(cache_dir()).unwrap();
        let models = load(&cache_dir(), Some("cuda:0"))
            .await
            .expect("cuda load failed");

        let q = "how do I fix a tokio deadlock";
        let related = "debugging async rust hangs";
        let unrelated = "baking sourdough bread";

        let vq = models.embedder.embed_query(q).await.unwrap();
        let vr = models.embedder.embed_query(related).await.unwrap();
        let vu = models.embedder.embed_query(unrelated).await.unwrap();
        let cos = |a: &[f32], b: &[f32]| -> f32 { a.iter().zip(b).map(|(x, y)| x * y).sum() };
        let sim_r = cos(&vq, &vr);
        let sim_u = cos(&vq, &vu);
        println!("cuda dense: related={sim_r:.4} unrelated={sim_u:.4}");
        assert!(sim_r > sim_u, "cuda dense: related must score higher");

        let mq = models.encoder.encode_query(q).await.unwrap();
        let mr = models.encoder.encode_doc(related).await.unwrap();
        let mu = models.encoder.encode_doc(unrelated).await.unwrap();
        let scores = NaiveMaxSim.maxsim(&mq, &[&mr, &mu]);
        println!(
            "cuda colbert: related={:.4} unrelated={:.4}",
            scores[0], scores[1]
        );
        assert!(
            scores[0] > scores[1],
            "cuda colbert: related must rank higher"
        );
    }
}
