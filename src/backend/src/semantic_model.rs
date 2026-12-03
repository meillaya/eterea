//! Optional local embedder for the semantic index.
//!
//! This module is only compiled with the `semantic` feature. It runs the int4
//! ONNX export of EmbeddingGemma 2's text tower through ONNX Runtime and
//! returns 768-dimensional L2-normalised vectors. The graph also accepts
//! optional image, video and audio features; the text path feeds empty tensors
//! so one model file serves text now and multimodal later.
//!
//! The task prefixes come from the model card. Documents are embedded with
//! `title: none | text: ` and queries with `task: search result | query: `.
//! Skipping them still embeds, but retrieval precision drops.

use crate::{Error, Result};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use tokenizers::Tokenizer;

pub const DOCUMENT_PREFIX: &str = "title: none | text: ";
pub const QUERY_PREFIX: &str = "task: search result | query: ";
pub const EMBEDDING_DIM: usize = 768;
pub const DEFAULT_MAX_TOKENS: usize = 256;

/// Where the desktop app and CLI look for the model by default.
///
/// `ETEREA_GEMMA_DIR` overrides it (the installer and the app share the
/// variable, like `ETEREA_SIGLIP_DIR` for the image towers).
pub fn default_model_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("ETEREA_GEMMA_DIR") {
        return std::path::PathBuf::from(dir);
    }
    dirs::cache_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("eterea")
        .join("models")
        .join("embeddinggemma-2-onnx")
}

/// The model graph and tokenizer inside [`default_model_dir`].
pub fn default_model_paths() -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = default_model_dir();
    (
        dir.join("onnx").join("model_q4.onnx"),
        dir.join("tokenizer.json"),
    )
}

fn onnx(error: impl std::fmt::Display) -> Error {
    Error::Other(format!("onnx runtime: {error}"))
}

/// ONNX Runtime allows one environment per process; every embedder shares it.
pub(crate) fn environment() -> Result<&'static Environment> {
    static ENVIRONMENT: OnceLock<std::result::Result<Environment, String>> = OnceLock::new();
    let environment = ENVIRONMENT.get_or_init(|| {
        ort::init()
            .with_name("eterea-semantic")
            .build()
            .map_err(|error| error.to_string())
    });
    environment
        .as_ref()
        .map_err(|error| Error::Other(format!("onnx runtime: {error}")))
}

/// A loaded embedding model. Construction is the expensive step; one instance
/// can serve many queries or an indexing pass.
pub struct Embedder {
    session: Mutex<Session>,
    tokenizer: Tokenizer,
    max_tokens: usize,
}

impl Embedder {
    pub fn load(model: &Path, tokenizer: &Path) -> Result<Self> {
        let environment = environment()?;
        let session = Session::builder(environment)
            .map_err(onnx)?
            .with_intra_threads(8)
            .map_err(onnx)?
            .commit_from_file(model)
            .map_err(onnx)?;
        let tokenizer = Tokenizer::from_file(tokenizer)
            .map_err(|error| Error::Other(format!("tokenizer: {error}")))?;
        Ok(Self {
            session: Mutex::new(session),
            tokenizer,
            max_tokens: DEFAULT_MAX_TOKENS,
        })
    }

    pub fn dimensions(&self) -> usize {
        EMBEDDING_DIM
    }

    /// Embed one search query.
    pub fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        let mut rows = self.embed_texts(&[format!("{QUERY_PREFIX}{query}")])?;
        rows.pop()
            .ok_or_else(|| Error::Other("model returned no query embedding".into()))
    }

    /// Embed documents for the index, in batches.
    pub fn embed_documents(&self, documents: &[String]) -> Result<Vec<Vec<f32>>> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }
        let prefixed: Vec<String> = documents
            .iter()
            .map(|document| format!("{DOCUMENT_PREFIX}{document}"))
            .collect();
        self.embed_texts(&prefixed)
    }

    fn embed_texts(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let encodings = self
            .tokenizer
            .encode_batch(texts.to_vec(), true)
            .map_err(|error| Error::Other(format!("tokenizer: {error}")))?;

        let mut rows: Vec<(Vec<i64>, Vec<i64>)> = Vec::with_capacity(texts.len());
        let mut max_len = 0;
        for encoding in &encodings {
            let ids: Vec<i64> = encoding
                .get_ids()
                .iter()
                .take(self.max_tokens)
                .map(|id| *id as i64)
                .collect();
            if ids.is_empty() {
                return Err(Error::Other("model input tokenized to nothing".into()));
            }
            let mask: Vec<i64> = encoding
                .get_attention_mask()
                .iter()
                .take(self.max_tokens)
                .map(|value| *value as i64)
                .collect();
            max_len = max_len.max(ids.len());
            rows.push((ids, mask));
        }

        let batch = rows.len();
        let mut input_ids = Vec::with_capacity(batch * max_len);
        let mut attention = Vec::with_capacity(batch * max_len);
        for (mut ids, mut mask) in rows {
            ids.resize(max_len, 0);
            mask.resize(max_len, 0);
            input_ids.extend(ids);
            attention.extend(mask);
        }

        let input_ids = Tensor::from_array(([batch, max_len], input_ids)).map_err(onnx)?;
        let attention = Tensor::from_array(([batch, max_len], attention)).map_err(onnx)?;
        // The text path has no media tokens; the graph still declares the
        // optional modality inputs, so feed empty (0, 512) tensors.
        let image = Tensor::from_array(([0usize, 512usize], Vec::<f32>::new())).map_err(onnx)?;
        let video = Tensor::from_array(([0usize, 512usize], Vec::<f32>::new())).map_err(onnx)?;
        let audio = Tensor::from_array(([0usize, 512usize], Vec::<f32>::new())).map_err(onnx)?;

        let mut session = self
            .session
            .lock()
            .map_err(|_| Error::Other("embedding session lock poisoned".into()))?;
        let outputs = session
            .run(ort::inputs![
                "input_ids" => input_ids,
                "attention_mask" => attention,
                "image_features" => image,
                "video_features" => video,
                "audio_features" => audio,
            ])
            .map_err(onnx)?;
        let (shape, data) = outputs["sentence_embedding"]
            .try_extract_tensor::<f32>()
            .map_err(onnx)?;
        if shape.len() != 2 || shape[0] != batch as i64 || shape[1] != EMBEDDING_DIM as i64 {
            return Err(Error::Other(format!(
                "model returned shape {shape:?}, expected [{batch}, {EMBEDDING_DIM}]"
            )));
        }

        let mut vectors = Vec::with_capacity(batch);
        let (rows, _remainder) = data.as_chunks::<EMBEDDING_DIM>();
        for row in rows {
            let mut vector = row.to_vec();
            if !eterea_logic::semantic::normalize(&mut vector) {
                return Err(Error::Other(
                    "model returned a zero or non-finite embedding".into(),
                ));
            }
            vectors.push(vector);
        }
        Ok(vectors)
    }
}

#[cfg(test)]
mod tests {
    use super::Embedder;
    use std::path::PathBuf;

    fn model_dir() -> Option<PathBuf> {
        std::env::var_os("ETEREA_EMBED_MODEL_DIR").map(PathBuf::from)
    }

    /// Ignored by default: it needs the downloaded model. Run with
    /// `ETEREA_EMBED_MODEL_DIR=.work/models/embeddinggemma-2-onnx`.
    #[test]
    #[ignore = "needs the ONNX model and tokenizer"]
    fn embeds_a_query_closer_to_its_document() {
        let Some(dir) = model_dir() else {
            return;
        };
        let embedder =
            Embedder::load(&dir.join("onnx/model_q4.onnx"), &dir.join("tokenizer.json")).unwrap();
        let documents = embedder
            .embed_documents(&[
                "A thread about learning to cook risotto at home.".to_string(),
                "Rust memory layout and ownership explained.".to_string(),
            ])
            .unwrap();
        let query = embedder.embed_query("how do I cook risotto").unwrap();
        assert_eq!(query.len(), 768);
        let risotto = eterea_logic::semantic::dot(&query, &documents[0]).unwrap();
        let rust = eterea_logic::semantic::dot(&query, &documents[1]).unwrap();
        assert!(risotto > 0.7, "risotto similarity {risotto}");
        assert!(risotto > rust, "risotto {risotto} vs rust {rust}");
    }
}
