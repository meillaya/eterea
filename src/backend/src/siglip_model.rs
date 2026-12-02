//! Optional SigLIP 2 encoders for image retrieval.
//!
//! Two int8 ONNX exports of `google/siglip2-base-patch16-224`:
//!
//! * the **text tower** embeds a search query at retrieval time;
//! * the **vision tower** embeds one image for the index (224×224 RGB input).
//!
//! Both outputs are 768-dimensional and share one space, so a text query can
//! rank images by cosine similarity without a second network.
//!
//! The tokenizer's own configuration pads to a fixed 64 tokens (pad id 0) with
//! an `<eos>` suffix; SigLIP's text tower has no attention mask, so padding is
//! part of the input contract rather than something to trim. Images are
//! rescaled to 0..1 and normalised with mean/std 0.5, matching the model's
//! preprocessor.
//!
//! Only compiled with the `semantic` feature, like the text embedder.

use super::semantic_model::environment;
use crate::{Error, Result};
use ort::session::Session;
use ort::value::Tensor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokenizers::Tokenizer;

/// The model name stored beside every media embedding. Changing the export
/// changes this string, so old vectors stay valid and are simply not queried.
pub const SIGLIP_MODEL_NAME: &str = "siglip2-base-patch16-224-int8";
/// Embedding width of both towers.
pub const SIGLIP_DIM: usize = 768;
/// Fixed token count of the text tower (pad id 0, `<eos>` suffix).
pub const SIGLIP_TEXT_TOKENS: usize = 64;
/// Side of the square RGB input the vision tower expects.
pub const SIGLIP_IMAGE_SIDE: u32 = 224;
const PAD_ID: i64 = 0;

/// Where the desktop app and CLI look for the export by default.
pub fn default_model_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("eterea")
        .join("models")
        .join(SIGLIP_MODEL_NAME)
}

/// The files the text tower needs: the ONNX graph and the tokenizer.
pub fn default_text_paths() -> (PathBuf, PathBuf) {
    let dir = default_model_dir();
    (dir.join("text_model_int8.onnx"), dir.join("tokenizer.json"))
}

/// The file the vision tower needs.
pub fn default_vision_path() -> PathBuf {
    default_model_dir().join("vision_model_int8.onnx")
}

fn onnx(error: impl std::fmt::Display) -> Error {
    Error::Other(format!("onnx runtime: {error}"))
}

fn session(model: &Path) -> Result<Session> {
    let debug = std::env::var_os("ETEREA_SEARCH_DEBUG").is_some();
    if debug {
        eprintln!("siglip: session open {}", model.display());
    }
    let environment = environment()?;
    let session = Session::builder(environment)
        .map_err(onnx)?
        .with_intra_threads(8)
        .map_err(onnx)?
        .commit_from_file(model)
        .map_err(onnx)?;
    if debug {
        eprintln!("siglip: session ready");
    }
    Ok(session)
}

/// The text half of SigLIP: turn a search query into a 768-d vector.
pub struct SiglipText {
    session: Mutex<Session>,
    tokenizer: Tokenizer,
}

impl SiglipText {
    pub fn load(model: &Path, tokenizer: &Path) -> Result<Self> {
        let debug = std::env::var_os("ETEREA_SEARCH_DEBUG").is_some();
        if debug {
            eprintln!("siglip: tokenizer load");
        }
        let tokenizer = Tokenizer::from_file(tokenizer)
            .map_err(|error| Error::Other(format!("tokenizer: {error}")))?;
        if debug {
            eprintln!("siglip: tokenizer ready");
        }
        Ok(Self {
            session: Mutex::new(session(model)?),
            tokenizer,
        })
    }

    pub fn dimensions(&self) -> usize {
        SIGLIP_DIM
    }

    pub fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        let mut rows = self.embed_queries(&[query.to_string()])?;
        rows.pop()
            .ok_or_else(|| Error::Other("model returned no image-query embedding".into()))
    }

    pub fn embed_queries(&self, queries: &[String]) -> Result<Vec<Vec<f32>>> {
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        let encodings = self
            .tokenizer
            .encode_batch(queries.to_vec(), true)
            .map_err(|error| Error::Other(format!("tokenizer: {error}")))?;
        let batch = encodings.len();
        let mut ids = Vec::with_capacity(batch * SIGLIP_TEXT_TOKENS);
        for encoding in &encodings {
            let mut row: Vec<i64> = encoding
                .get_ids()
                .iter()
                .take(SIGLIP_TEXT_TOKENS)
                .map(|id| *id as i64)
                .collect();
            if row.is_empty() {
                return Err(Error::Other("image query tokenized to nothing".into()));
            }
            // The tower has no attention mask; pad to its trained length so
            // queries of every size see the same input shape.
            row.resize(SIGLIP_TEXT_TOKENS, PAD_ID);
            ids.extend(row);
        }
        let input = Tensor::from_array(([batch, SIGLIP_TEXT_TOKENS], ids)).map_err(onnx)?;
        let mut session = self
            .session
            .lock()
            .map_err(|_| Error::Other("siglip text session lock poisoned".into()))?;
        let outputs = session
            .run(ort::inputs!["input_ids" => input])
            .map_err(onnx)?;
        collect(&outputs, batch)
    }
}

/// The vision half of SigLIP: turn one decoded image into a 768-d vector.
pub struct SiglipVision {
    session: Mutex<Session>,
}

impl SiglipVision {
    pub fn load(model: &Path) -> Result<Self> {
        Ok(Self {
            session: Mutex::new(session(model)?),
        })
    }

    pub fn dimensions(&self) -> usize {
        SIGLIP_DIM
    }

    /// Embed one row-major RGB square in 0..1 floats (side × side × 3).
    pub fn embed_image(&self, rgb_square: &[f32]) -> Result<Vec<f32>> {
        let mut rows = self.embed_images(&[rgb_square.to_vec()])?;
        rows.pop()
            .ok_or_else(|| Error::Other("model returned no image embedding".into()))
    }

    pub fn embed_images(&self, images: &[Vec<f32>]) -> Result<Vec<Vec<f32>>> {
        if images.is_empty() {
            return Ok(Vec::new());
        }
        let side = SIGLIP_IMAGE_SIDE as usize;
        let plane = side * side;
        let batch = images.len();
        let mut pixels = Vec::with_capacity(batch * plane * 3);
        for image in images {
            if image.len() != plane * 3 {
                return Err(Error::Other(format!(
                    "image has {} values, expected {}",
                    image.len(),
                    plane * 3
                )));
            }
            // Interleaved RGB 0..1 becomes CHW in −1..1: (x − 0.5) / 0.5.
            for channel in 0..3 {
                for pixel in 0..plane {
                    let value = image[pixel * 3 + channel];
                    if !value.is_finite() {
                        return Err(Error::Other("image has a non-finite pixel".into()));
                    }
                    pixels.push(value.mul_add(2.0, -1.0));
                }
            }
        }
        let input = Tensor::from_array(([batch, 3, side, side], pixels)).map_err(onnx)?;
        let mut session = self
            .session
            .lock()
            .map_err(|_| Error::Other("siglip vision session lock poisoned".into()))?;
        let outputs = session
            .run(ort::inputs!["pixel_values" => input])
            .map_err(onnx)?;
        collect(&outputs, batch)
    }
}

/// Read `pooler_output` as `[batch, 768]` and L2-normalise every row.
fn collect(outputs: &ort::session::SessionOutputs<'_>, batch: usize) -> Result<Vec<Vec<f32>>> {
    let (shape, data) = outputs["pooler_output"]
        .try_extract_tensor::<f32>()
        .map_err(onnx)?;
    if shape.len() != 2 || shape[0] != batch as i64 || shape[1] != SIGLIP_DIM as i64 {
        return Err(Error::Other(format!(
            "model returned shape {shape:?}, expected [{batch}, {SIGLIP_DIM}]"
        )));
    }
    let mut vectors = Vec::with_capacity(batch);
    for row in data.as_chunks::<SIGLIP_DIM>().0.iter() {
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

#[cfg(test)]
mod tests {
    use super::{SiglipText, SiglipVision, SIGLIP_DIM, SIGLIP_IMAGE_SIDE, SIGLIP_MODEL_NAME};
    use std::path::PathBuf;

    fn model_dir() -> Option<PathBuf> {
        std::env::var_os("ETEREA_SIGLIP_DIR").map(PathBuf::from)
    }

    /// A 224×224 RGB square: a saturated background with a contrasting block
    /// in the middle, so the tower sees a shape rather than a flat colour.
    fn square(background: [u8; 3], block: [u8; 3]) -> Vec<f32> {
        let side = SIGLIP_IMAGE_SIDE as usize;
        let mut pixels = Vec::with_capacity(side * side * 3);
        for y in 0..side {
            for x in 0..side {
                let inside =
                    (side / 3..side * 2 / 3).contains(&x) && (side / 3..side * 2 / 3).contains(&y);
                let color = if inside { block } else { background };
                pixels.extend(color.iter().map(|value| f32::from(*value) / 255.0));
            }
        }
        pixels
    }

    /// Ignored by default: it needs the 378 MB ONNX export. Run with
    /// `ETEREA_SIGLIP_DIR=.work/models/siglip2-base-224`.
    #[test]
    #[ignore = "needs the SigLIP ONNX export"]
    fn text_query_ranks_the_matching_image_first() {
        let Some(dir) = model_dir() else {
            return;
        };
        let text = SiglipText::load(
            &dir.join("text_model_int8.onnx"),
            &dir.join("tokenizer.json"),
        )
        .unwrap();
        let vision = SiglipVision::load(&dir.join("vision_model_int8.onnx")).unwrap();

        let red = square([220, 30, 30], [250, 250, 250]);
        let blue = square([30, 40, 220], [250, 250, 250]);
        let images = vision.embed_images(&[red, blue]).unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].len(), SIGLIP_DIM);
        assert_ne!(images[0], images[1]);

        let query = text.embed_query("a red square").unwrap();
        let red_score = eterea_logic::semantic::dot(&query, &images[0]).unwrap();
        let blue_score = eterea_logic::semantic::dot(&query, &images[1]).unwrap();
        assert!(
            red_score > blue_score,
            "red {red_score} should beat blue {blue_score} for {SIGLIP_MODEL_NAME}"
        );
    }
}

#[cfg(test)]
mod coexistence_tests {
    use super::{default_model_dir, SiglipText};
    use crate::semantic_model::{default_model_paths, Embedder};

    /// Ignored by default: needs both installed models. Proves the app can hold
    /// the text embedder and the SigLIP text tower in one process.
    #[test]
    #[ignore = "needs the EmbeddingGemma and SigLIP models"]
    fn the_text_embedder_and_siglip_tower_load_in_one_process() {
        let (model, tokenizer) = default_model_paths();
        let embedder = Embedder::load(&model, &tokenizer).expect("embedder");
        let _ = embedder.embed_query("hello").expect("embed");
        let dir = default_model_dir();
        let started = std::time::Instant::now();
        let siglip = SiglipText::load(
            &dir.join("text_model_int8.onnx"),
            &dir.join("tokenizer.json"),
        )
        .expect("siglip text tower");
        eprintln!(
            "siglip load after embedder: {:.1} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
        let _ = siglip.embed_query("a red square").expect("siglip embed");
    }
}
