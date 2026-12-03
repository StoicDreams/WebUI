//! Meaning vectors for site search. A static embedding model (minishlab/potion-base-4M, MIT license) turns text into
//! 128 numbers: the text is split into WordPiece tokens as BERT does, and its vector is the average of its tokens'
//! vectors, scaled to length 1. Texts about the same thing get vectors that point the same way.
//!
//! `webapp_post_build search-index` uses this crate to give each passage of a site a vector, and `webui-site-search`
//! loads its WebAssembly build to give the visitor's question one, so both are made by exactly the same code.

use std::collections::HashMap;
use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

/// The model every site's index is built with. It ships inside this crate and on the CDN as `webui/search/`.
pub const MODEL_NAME: &str = "potion-base-4M";
/// The model file, in the format [`Model::from_bytes`] reads.
pub const MODEL_BYTES: &[u8] = include_bytes!("../model/potion-base-4M.wuie");
const FORMAT_VERSION: u32 = 1;
/// Longer texts only use their first tokens, as the model was trained.
const MAX_TOKENS: usize = 512;
/// Words longer than this are an unknown token, as in BERT.
const MAX_WORD_CHARS: usize = 100;

/// A loaded model: the vocabulary and each token's vector.
pub struct Model {
    dims: usize,
    scales: Vec<f32>,
    weights: Vec<i8>,
    vocab: HashMap<String, u32>,
}

impl Model {
    /// Reads a model file: b"WUIE", little-endian u32 format version, dims, rows, and vocabulary byte length, a f32 scale
    /// per row, the rows as i8, then the vocabulary, one token per line in id order.
    pub fn from_bytes(bytes: &[u8]) -> Result<Model, String> {
        let u32_at = |at: usize| -> Result<u32, String> {
            bytes
                .get(at..at + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .ok_or_else(|| "the model file is cut short".to_string())
        };
        if bytes.get(0..4) != Some(b"WUIE") {
            return Err("not a Web UI search model file".to_string());
        }
        if u32_at(4)? != FORMAT_VERSION {
            return Err("the model file is from another format version".to_string());
        }
        let dims = u32_at(8)? as usize;
        let rows = u32_at(12)? as usize;
        let vocab_len = u32_at(16)? as usize;
        let scales_at = 20;
        let weights_at = scales_at + rows * 4;
        let vocab_at = weights_at + rows * dims;
        if bytes.len() != vocab_at + vocab_len {
            return Err("the model file's size doesn't match its header".to_string());
        }
        let scales = bytes[scales_at..weights_at]
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        let weights = bytes[weights_at..vocab_at].iter().map(|&b| b as i8).collect();
        let text = std::str::from_utf8(&bytes[vocab_at..]).map_err(|_| "the vocabulary isn't UTF-8".to_string())?;
        let vocab: HashMap<String, u32> = text.split('\n').enumerate().map(|(i, token)| (token.to_string(), i as u32)).collect();
        if vocab.len() != rows {
            return Err("the vocabulary doesn't match the model's rows".to_string());
        }
        Ok(Model { dims, scales, weights, vocab })
    }

    /// The model that ships with this crate.
    pub fn bundled() -> Model {
        Model::from_bytes(MODEL_BYTES).expect("the bundled model file is valid")
    }

    pub fn dims(&self) -> usize {
        self.dims
    }

    /// The token ids of a text, without unknown tokens, at most [`MAX_TOKENS`].
    pub fn tokenize(&self, text: &str) -> Vec<u32> {
        let unknown = self.vocab.get("[UNK]").copied();
        let mut ids = Vec::new();
        for word in basic_words(text) {
            for id in self.word_pieces(&word) {
                if Some(id) != unknown {
                    ids.push(id);
                    if ids.len() == MAX_TOKENS {
                        return ids;
                    }
                }
            }
        }
        ids
    }

    /// A word as WordPiece tokens: the longest known start, then the longest known `##` continuations. A word that can't
    /// be split this way is one unknown token.
    fn word_pieces(&self, word: &str) -> Vec<u32> {
        let unknown = || self.vocab.get("[UNK]").copied().into_iter().collect();
        let chars: Vec<char> = word.chars().collect();
        if chars.len() > MAX_WORD_CHARS {
            return unknown();
        }
        let mut pieces = Vec::new();
        let mut start = 0;
        while start < chars.len() {
            let mut end = chars.len();
            let mut found = None;
            while start < end {
                let piece: String = chars[start..end].iter().collect();
                let piece = if start > 0 { format!("##{piece}") } else { piece };
                if let Some(&id) = self.vocab.get(&piece) {
                    found = Some(id);
                    break;
                }
                end -= 1;
            }
            match found {
                Some(id) => pieces.push(id),
                None => return unknown(),
            }
            start = end;
        }
        pieces
    }

    /// The text's meaning vector, scaled to length 1, or all zeros for a text with no known tokens.
    pub fn embed(&self, text: &str) -> Vec<f32> {
        let ids = self.tokenize(text);
        let mut sum = vec![0f32; self.dims];
        for &id in &ids {
            let row = id as usize;
            let scale = self.scales[row];
            for (value, &weight) in sum.iter_mut().zip(&self.weights[row * self.dims..(row + 1) * self.dims]) {
                *value += weight as f32 * scale;
            }
        }
        normalize(&mut sum);
        sum
    }
}

fn normalize(vector: &mut [f32]) {
    let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if length > 0.0 {
        vector.iter_mut().for_each(|v| *v /= length);
    }
}

/// A vector as 8-bit numbers and the scale that turns them back: each number is the value divided by the scale. Search
/// indexes store passage vectors this way, at a quarter of the size, with no loss of ranking.
pub fn quantize(vector: &[f32]) -> (Vec<i8>, f32) {
    let largest = vector.iter().fold(0f32, |most, v| most.max(v.abs()));
    let scale = if largest > 0.0 { largest / 127.0 } else { 1.0 };
    (vector.iter().map(|v| (v / scale).round().clamp(-127.0, 127.0) as i8).collect(), scale)
}

/// Splits text into words as BERT's basic tokenizer does for an uncased model: control characters dropped, Chinese,
/// Japanese, and Korean ideographs as words of their own, lowercase with accents removed, and every punctuation mark
/// its own word.
pub fn basic_words(text: &str) -> Vec<String> {
    let mut cleaned = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\0' || ch == '\u{fffd}' || is_control(ch) {
            continue;
        }
        if is_ideograph(ch) {
            cleaned.push(' ');
            cleaned.push(ch);
            cleaned.push(' ');
        } else if is_whitespace(ch) {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let mut words = Vec::new();
    for token in cleaned.split(' ').filter(|t| !t.is_empty()) {
        let plain: String = token
            .to_lowercase()
            .nfd()
            .filter(|&c| get_general_category(c) != GeneralCategory::NonspacingMark)
            .collect();
        let mut current = String::new();
        for ch in plain.chars() {
            if is_punctuation(ch) {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
                words.push(ch.to_string());
            } else {
                current.push(ch);
            }
        }
        if !current.is_empty() {
            words.push(current);
        }
    }
    words
}

fn is_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r') || get_general_category(ch) == GeneralCategory::SpaceSeparator
}

fn is_control(ch: char) -> bool {
    if matches!(ch, '\t' | '\n' | '\r') {
        return false;
    }
    matches!(get_general_category(ch), GeneralCategory::Control | GeneralCategory::Format)
}

fn is_punctuation(ch: char) -> bool {
    let code = ch as u32;
    if (33..=47).contains(&code) || (58..=64).contains(&code) || (91..=96).contains(&code) || (123..=126).contains(&code) {
        return true;
    }
    matches!(
        get_general_category(ch),
        GeneralCategory::ConnectorPunctuation
            | GeneralCategory::DashPunctuation
            | GeneralCategory::OpenPunctuation
            | GeneralCategory::ClosePunctuation
            | GeneralCategory::InitialPunctuation
            | GeneralCategory::FinalPunctuation
            | GeneralCategory::OtherPunctuation
    )
}

fn is_ideograph(ch: char) -> bool {
    matches!(ch as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF | 0x2A700..=0x2B73F
        | 0x2B740..=0x2B81F | 0x2B820..=0x2CEAF | 0xF900..=0xFAFF | 0x2F800..=0x2FA1F)
}

/// The browser build's interface, for `webui-site-search`.
#[cfg(feature = "wasm")]
mod web {
    use wasm_bindgen::prelude::*;

    /// A model loaded from the bytes of its file (`webui/search/potion-base-4M.wuie` on the CDN).
    #[wasm_bindgen]
    pub struct SearchModel(super::Model);

    #[wasm_bindgen]
    impl SearchModel {
        #[wasm_bindgen(constructor)]
        pub fn new(bytes: &[u8]) -> Result<SearchModel, JsError> {
            super::Model::from_bytes(bytes).map(SearchModel).map_err(|err| JsError::new(&err))
        }

        /// The text's meaning vector, length 1, to compare with passages' vectors by dot product.
        pub fn embed(&self, text: &str) -> Vec<f32> {
            self.0.embed(text)
        }

        #[wasm_bindgen(getter)]
        pub fn dims(&self) -> usize {
            self.0.dims()
        }
    }

    /// The model the passage vectors in a site's index were made with must be this one.
    #[wasm_bindgen(js_name = modelName)]
    pub fn model_name() -> String {
        super::MODEL_NAME.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference() -> Vec<serde_json::Value> {
        serde_json::from_str(include_str!("../tests/fixtures/reference.json")).unwrap()
    }

    #[test]
    fn tokens_match_the_reference_tokenizer() {
        let model = Model::bundled();
        for case in reference() {
            let expected: Vec<u32> = case["tokens"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
            assert_eq!(model.tokenize(case["text"].as_str().unwrap()), expected, "{}", case["text"]);
        }
    }

    #[test]
    fn vectors_match_the_reference_model() {
        let model = Model::bundled();
        for case in reference() {
            let expected: Vec<f32> = case["vector"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
            let found = model.embed(case["text"].as_str().unwrap());
            let similarity: f32 = found.iter().zip(&expected).map(|(a, b)| a * b).sum();
            assert!(similarity > 0.9999, "{}: {similarity}", case["text"]);
        }
    }

    #[test]
    fn related_texts_are_closer_than_unrelated_ones() {
        let model = Model::bundled();
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        let question = model.embed("shrink a movie so I can email it");
        let related = model.embed("Compress a video to make the file smaller");
        let unrelated = model.embed("Generate a strong random password");
        assert!(dot(&question, &related) > dot(&question, &unrelated));
    }

    #[test]
    fn quantized_vectors_keep_their_direction() {
        let model = Model::bundled();
        let vector = model.embed("Run scripts and answer their prompts");
        let (values, scale) = quantize(&vector);
        let back: Vec<f32> = values.iter().map(|&v| v as f32 * scale).collect();
        let similarity: f32 = vector.iter().zip(&back).map(|(a, b)| a * b).sum::<f32>()
            / back.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!(similarity > 0.999);
    }

    #[test]
    fn text_with_no_known_tokens_is_all_zeros_and_bad_files_are_refused() {
        let model = Model::bundled();
        assert!(model.embed("").iter().all(|&v| v == 0.0));
        assert!(Model::from_bytes(b"nope").is_err());
        let mut cut = MODEL_BYTES.to_vec();
        cut.truncate(cut.len() - 1);
        assert!(Model::from_bytes(&cut).is_err());
    }
}
