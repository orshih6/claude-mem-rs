//! The local models run in-process with tract (pure Rust ONNX runtime).
//!
//! Embedder (all-MiniLM-L6-v2): same pipeline as sentence-transformers:
//! WordPiece ids, the BERT model, mean pooling over the attention mask, L2
//! normalization. Reranker (ms-marco-MiniLM-L6-v2): the query and passage
//! as one pair, the model's single logit is the score. One text per run, so
//! there is no padding.

use std::path::Path;
use std::sync::Arc;

use tract_onnx::prelude::*;

use crate::embed::{normalize, Embedder};
use crate::models::ModelSpec;
use crate::rerank::Reranker;
use crate::tokenizer::BertTokenizer;

type Plan = Arc<TypedRunnableModel>;

pub struct OnnxEmbedder {
    name: String,
    dim: usize,
    tokenizer: BertTokenizer,
    plan: Plan,
    /// Model input names, in the model's order.
    inputs: Vec<String>,
}

/// Loads and optimizes `model.onnx`; returns the plan and its input names
/// in the model's order.
fn load_plan(dir: &Path) -> Result<(Plan, Vec<String>), String> {
    let model = tract_onnx::onnx()
        .model_for_path(dir.join("model.onnx"))
        .map_err(|e| format!("load model.onnx: {e}"))?;
    let inputs: Vec<String> = model
        .input_outlets()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|o| model.node(o.node).name.clone())
        .collect();
    let plan = model
        .into_optimized()
        .map_err(|e| format!("optimize: {e}"))?
        .into_runnable()
        .map_err(|e| format!("plan: {e}"))?;
    Ok((plan, inputs))
}

/// Runs a BERT plan on one sequence (no padding).
fn run_bert(
    plan: &Plan,
    inputs: &[String],
    ids: &[i64],
    types: &[i64],
) -> Result<TVec<TValue>, String> {
    let n = ids.len();
    let tensor = |v: Vec<i64>| -> Result<TValue, String> {
        Ok(tract_ndarray::Array2::from_shape_vec((1, n), v)
            .map_err(|e| e.to_string())?
            .into_tensor()
            .into_tvalue())
    };
    let mut args: TVec<TValue> = tvec![];
    for name in inputs {
        let v = match name.as_str() {
            "input_ids" => ids.to_vec(),
            "attention_mask" => vec![1; n],
            "token_type_ids" => types.to_vec(),
            other => return Err(format!("unexpected model input {other}")),
        };
        args.push(tensor(v)?);
    }
    plan.run(args).map_err(|e| format!("run: {e}"))
}

impl OnnxEmbedder {
    pub fn load(dir: &Path, spec: &ModelSpec) -> Result<OnnxEmbedder, String> {
        let vocab = std::fs::read_to_string(dir.join("vocab.txt")).map_err(|e| e.to_string())?;
        let tokenizer = BertTokenizer::from_vocab(&vocab, spec.max_len)?;
        let (plan, inputs) = load_plan(dir)?;
        Ok(OnnxEmbedder {
            name: spec.name.to_string(),
            dim: spec.dim,
            tokenizer,
            plan,
            inputs,
        })
    }

    fn embed_one(&self, text: &str) -> Result<Vec<f32>, String> {
        let ids = self.tokenizer.encode(text);
        let types = vec![0; ids.len()];
        let out = run_bert(&self.plan, &self.inputs, &ids, &types)?;
        let hidden = out[0]
            .to_plain_array_view::<f32>()
            .map_err(|e| e.to_string())?;
        let shape = hidden.shape().to_vec();
        if shape.len() != 3 || shape[2] != self.dim {
            return Err(format!("unexpected output shape {shape:?}"));
        }
        // Mean pooling; every position is attended (no padding).
        let mut v = vec![0f32; self.dim];
        for t in 0..shape[1] {
            for (d, x) in v.iter_mut().enumerate() {
                *x += hidden[[0, t, d]];
            }
        }
        for x in v.iter_mut() {
            *x /= shape[1] as f32;
        }
        normalize(&mut v);
        Ok(v)
    }
}

impl Embedder for OnnxEmbedder {
    fn model_id(&self) -> &str {
        &self.name
    }

    fn dim(&self) -> usize {
        self.dim
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        texts.iter().map(|t| self.embed_one(t)).collect()
    }
}

pub struct OnnxReranker {
    name: String,
    tokenizer: BertTokenizer,
    plan: Plan,
    inputs: Vec<String>,
}

impl OnnxReranker {
    pub fn load(dir: &Path, spec: &ModelSpec) -> Result<OnnxReranker, String> {
        let vocab = std::fs::read_to_string(dir.join("vocab.txt")).map_err(|e| e.to_string())?;
        let tokenizer = BertTokenizer::from_vocab(&vocab, spec.max_len)?;
        let (plan, inputs) = load_plan(dir)?;
        Ok(OnnxReranker {
            name: spec.name.to_string(),
            tokenizer,
            plan,
            inputs,
        })
    }
}

impl Reranker for OnnxReranker {
    fn model_id(&self) -> &str {
        &self.name
    }

    fn score(&self, query: &str, passages: &[&str]) -> Result<Vec<f32>, String> {
        passages
            .iter()
            .map(|p| {
                let (ids, types) = self.tokenizer.encode_pair(query, p);
                let out = run_bert(&self.plan, &self.inputs, &ids, &types)?;
                let logits = out[0]
                    .to_plain_array_view::<f32>()
                    .map_err(|e| e.to_string())?;
                logits
                    .iter()
                    .next()
                    .copied()
                    .ok_or_else(|| "empty reranker output".to_string())
            })
            .collect()
    }
}
