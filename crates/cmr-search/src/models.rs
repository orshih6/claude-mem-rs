//! The local embedding model: where it lives, how it is fetched, and how
//! the configured embedder is chosen.
//!
//! The model is downloaded only by `cmr models fetch`, from its original
//! public source, pinned to one revision and checked against SHA-256
//! hashes. Nothing else in cmr downloads anything.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cmr_core::config::SearchConfig;
use cmr_core::paths::DataDir;
use sha2::{Digest, Sha256};

use crate::embed::{Embedder, FakeEmbedder};
use crate::rerank::{FakeReranker, Reranker};

/// One file of a model.
#[derive(Debug, Clone, Copy)]
pub struct ModelFile {
    /// Name on disk under `<data>/models/<model>/`.
    pub name: &'static str,
    /// Path in the source repository.
    pub source_path: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

/// What a model is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelKind {
    /// Turns a text into a vector (`search.model`).
    Embedder,
    /// Scores a query and a candidate together (`search.rerank_model`).
    Reranker,
}

impl ModelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ModelKind::Embedder => "embedder",
            ModelKind::Reranker => "reranker",
        }
    }
}

/// A model cmr knows how to fetch and run.
#[derive(Debug, Clone, Copy)]
pub struct ModelSpec {
    pub name: &'static str,
    pub kind: ModelKind,
    pub repo: &'static str,
    /// Git revision of the source repository the hashes were taken from.
    pub revision: &'static str,
    pub licence: &'static str,
    pub dim: usize,
    /// Word pieces per text, [CLS] and [SEP] included.
    pub max_len: usize,
    pub files: &'static [ModelFile],
}

impl ModelSpec {
    pub fn url(&self, f: &ModelFile) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repo, self.revision, f.source_path
        )
    }
}

/// all-MiniLM-L6-v2, the model claude-mem uses through Chroma. Apache-2.0.
/// Hashes are those of revision 1110a243 on Hugging Face.
pub const MINILM_L6_V2: ModelSpec = ModelSpec {
    name: "all-MiniLM-L6-v2",
    kind: ModelKind::Embedder,
    repo: "sentence-transformers/all-MiniLM-L6-v2",
    revision: "1110a243fdf4706b3f48f1d95db1a4f5529b4d41",
    licence: "Apache-2.0",
    dim: 384,
    max_len: 256,
    files: &[
        ModelFile {
            name: "model.onnx",
            source_path: "onnx/model.onnx",
            sha256: "6fd5d72fe4589f189f8ebc006442dbb529bb7ce38f8082112682524616046452",
            size: 90_405_214,
        },
        ModelFile {
            name: "vocab.txt",
            source_path: "vocab.txt",
            sha256: "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
            size: 231_508,
        },
    ],
};

/// ms-marco-MiniLM-L6-v2, a cross-encoder reranker trained on MS MARCO.
/// Apache-2.0. Same vocabulary as all-MiniLM-L6-v2. Hashes are those of
/// revision 233902d2 on Hugging Face.
pub const RERANK_MINILM_L6_V2: ModelSpec = ModelSpec {
    name: "ms-marco-MiniLM-L6-v2",
    kind: ModelKind::Reranker,
    repo: "cross-encoder/ms-marco-MiniLM-L6-v2",
    revision: "233902d25c440f23af6f7d6e94d2946bac0bee0a",
    licence: "Apache-2.0",
    dim: 1,
    max_len: 256,
    files: &[
        ModelFile {
            name: "model.onnx",
            source_path: "onnx/model.onnx",
            sha256: "5d3e70fd0c9ff14b9b5169a51e957b7a9c74897afd0a35ce4bd318150c1d4d4a",
            size: 91_011_230,
        },
        ModelFile {
            name: "vocab.txt",
            source_path: "vocab.txt",
            sha256: "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
            size: 231_508,
        },
    ],
};

/// Models `cmr models fetch` accepts.
pub const MODELS: &[ModelSpec] = &[MINILM_L6_V2, RERANK_MINILM_L6_V2];

pub fn spec(name: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().find(|m| m.name.eq_ignore_ascii_case(name))
}

/// A known model of one kind.
pub fn spec_of(name: &str, kind: ModelKind) -> Option<&'static ModelSpec> {
    spec(name).filter(|m| m.kind == kind)
}

pub fn model_dir(data: &DataDir, spec: &ModelSpec) -> PathBuf {
    data.root().join("models").join(spec.name)
}

/// True when every file is present with the expected size. (Hashes are
/// checked at fetch time and by `cmr models verify`, not on every start.)
pub fn is_installed(data: &DataDir, spec: &ModelSpec) -> bool {
    let dir = model_dir(data, spec);
    spec.files.iter().all(|f| {
        std::fs::metadata(dir.join(f.name))
            .map(|m| m.len() == f.size)
            .unwrap_or(false)
    })
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Recomputes every file's hash.
pub fn verify(data: &DataDir, spec: &ModelSpec) -> Result<(), String> {
    let dir = model_dir(data, spec);
    for f in spec.files {
        let p = dir.join(f.name);
        let got = sha256_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        if got != f.sha256 {
            return Err(format!(
                "{}: SHA-256 {got}, expected {}",
                p.display(),
                f.sha256
            ));
        }
    }
    Ok(())
}

#[cfg(feature = "fetch")]
fn licence_note(spec: &ModelSpec) -> String {
    format!(
        "Model: {name}\nSource: https://huggingface.co/{repo} (revision {rev})\nLicence: {lic}\n\n\
         This model was downloaded by `cmr models fetch` on the user's request.\n\
         It is distributed by its authors under the {lic} licence:\n\
         https://www.apache.org/licenses/LICENSE-2.0\n\
         Model card: https://huggingface.co/{repo}/blob/{rev}/README.md\n",
        name = spec.name,
        repo = spec.repo,
        rev = spec.revision,
        lic = spec.licence,
    )
}

/// Downloads every file of `spec` into its directory: to a `.part` file,
/// checked against the pinned hash, then renamed. A file already present
/// with the right hash is kept. Writes `LICENSE.txt` next to the model.
#[cfg(feature = "fetch")]
pub fn fetch(
    data: &DataDir,
    spec: &ModelSpec,
    mut progress: impl FnMut(&str),
) -> Result<PathBuf, String> {
    use std::io::{Read, Write};
    let dir = model_dir(data, spec);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("cmr/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| e.to_string())?;
    for f in spec.files {
        let dest = dir.join(f.name);
        if sha256_file(&dest).ok().as_deref() == Some(f.sha256) {
            progress(&format!("{}: already present", f.name));
            continue;
        }
        let url = spec.url(f);
        progress(&format!("{}: downloading {url}", f.name));
        let mut resp = client.get(&url).send().map_err(|e| format!("{url}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("{url}: HTTP {}", resp.status()));
        }
        let part = dir.join(format!("{}.part", f.name));
        let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 16];
        let mut total: u64 = 0;
        loop {
            let n = resp.read(&mut buf).map_err(|e| format!("{url}: {e}"))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > f.size + 1024 {
                let _ = std::fs::remove_file(&part);
                return Err(format!("{url}: larger than expected ({} bytes)", f.size));
            }
            h.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        out.sync_all().map_err(|e| e.to_string())?;
        let got = hex::encode(h.finalize());
        if got != f.sha256 {
            let _ = std::fs::remove_file(&part);
            return Err(format!(
                "{}: SHA-256 {got} does not match the pinned {}; nothing was installed",
                f.name, f.sha256
            ));
        }
        std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
        progress(&format!("{}: ok ({total} bytes, SHA-256 checked)", f.name));
    }
    std::fs::write(dir.join("LICENSE.txt"), licence_note(spec)).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// The embedder selected by config, or none with the reason.
pub struct EmbedderChoice {
    pub embedder: Option<Arc<dyn Embedder>>,
    /// Why there is no embedder, or what was chosen; for `status`/`doctor`.
    pub note: String,
}

/// Picks the embedder from `search.embedder`:
/// - `auto` (default): the ONNX model when it has been fetched, else none.
/// - `onnx`: the ONNX model; a note says when it is missing.
/// - `fake`: the deterministic test embedder (poor quality; for tests).
/// - `off`: none. Keyword search only.
///
/// Loading the ONNX model reads ~90 MB; callers load lazily.
pub fn load_embedder(data: &DataDir, cfg: &SearchConfig) -> EmbedderChoice {
    let none = |note: String| EmbedderChoice {
        embedder: None,
        note,
    };
    match cfg.embedder.trim() {
        "off" => none("embedder off (search.embedder = \"off\"): keyword search only".into()),
        "fake" => EmbedderChoice {
            embedder: Some(Arc::new(FakeEmbedder::builtin())),
            note: "fake test embedder (search.embedder = \"fake\"); not for real use".into(),
        },
        "auto" | "onnx" | "" => {
            let Some(spec) = spec_of(&cfg.model, ModelKind::Embedder) else {
                return none(format!(
                    "unknown embedding model {:?}; keyword search only",
                    cfg.model
                ));
            };
            if !is_installed(data, spec) {
                return none(format!(
                    "model {} not fetched; keyword search only (run `cmr models fetch`)",
                    spec.name
                ));
            }
            load_onnx(data, spec)
        }
        other => none(format!(
            "unknown search.embedder {other:?} (auto, onnx, fake, off); keyword search only"
        )),
    }
}

#[cfg(feature = "onnx")]
fn load_onnx(data: &DataDir, spec: &ModelSpec) -> EmbedderChoice {
    match crate::onnx::OnnxEmbedder::load(&model_dir(data, spec), spec) {
        Ok(e) => EmbedderChoice {
            embedder: Some(Arc::new(e)),
            note: format!("model {} (local, ONNX)", spec.name),
        },
        Err(e) => EmbedderChoice {
            embedder: None,
            note: format!(
                "model {} failed to load: {e}; keyword search only",
                spec.name
            ),
        },
    }
}

#[cfg(not(feature = "onnx"))]
fn load_onnx(_data: &DataDir, spec: &ModelSpec) -> EmbedderChoice {
    EmbedderChoice {
        embedder: None,
        note: format!(
            "model {} is fetched but this build has no `onnx` feature; keyword search only",
            spec.name
        ),
    }
}

/// The model id vectors are stored under for the configured embedder,
/// without loading it. `None` when vectors are off.
/// The reranker selected by config, or none with the reason.
pub struct RerankerChoice {
    pub reranker: Option<Arc<dyn Reranker>>,
    pub note: String,
}

/// Picks the reranker from `search.reranker`. With "auto" (the default)
/// it is used only when its model was fetched; search works the same
/// without it.
pub fn load_reranker(data: &DataDir, cfg: &SearchConfig) -> RerankerChoice {
    let none = |note: String| RerankerChoice {
        reranker: None,
        note,
    };
    if cfg.rerank_candidates == 0 {
        return none("reranker off (search.rerank_candidates = 0)".into());
    }
    match cfg.reranker.trim() {
        "off" => none("reranker off (search.reranker = \"off\")".into()),
        "fake" => RerankerChoice {
            reranker: Some(Arc::new(FakeReranker)),
            note: "fake test reranker (search.reranker = \"fake\"); not for real use".into(),
        },
        "auto" | "onnx" | "" => {
            let Some(spec) = spec_of(&cfg.rerank_model, ModelKind::Reranker) else {
                return none(format!("unknown reranker model {:?}", cfg.rerank_model));
            };
            if !is_installed(data, spec) {
                return none(format!(
                    "no reranker; model {} not fetched (cmr models fetch {})",
                    spec.name, spec.name
                ));
            }
            load_onnx_reranker(data, spec)
        }
        other => none(format!(
            "unknown search.reranker {other:?} (auto, onnx, fake, off); no reranker"
        )),
    }
}

/// What [`load_reranker`] would pick, without loading the model (for
/// `status` and `doctor`).
pub fn load_reranker_note(data: &DataDir, cfg: &SearchConfig) -> String {
    if cfg.rerank_candidates == 0 {
        return "no reranker (search.rerank_candidates = 0)".into();
    }
    match cfg.reranker.trim() {
        "off" => "no reranker (search.reranker = \"off\")".into(),
        "fake" => "fake test reranker".into(),
        "auto" | "onnx" | "" => match spec_of(&cfg.rerank_model, ModelKind::Reranker) {
            Some(s) if is_installed(data, s) => format!(
                "reranker {} reads the top {}",
                s.name, cfg.rerank_candidates
            ),
            Some(s) => format!("no reranker (optional: cmr models fetch {})", s.name),
            None => format!("unknown reranker model {:?}", cfg.rerank_model),
        },
        other => format!("unknown search.reranker {other:?}"),
    }
}

#[cfg(feature = "onnx")]
fn load_onnx_reranker(data: &DataDir, spec: &ModelSpec) -> RerankerChoice {
    match crate::onnx::OnnxReranker::load(&model_dir(data, spec), spec) {
        Ok(r) => RerankerChoice {
            reranker: Some(Arc::new(r)),
            note: format!("reranker {} (local, ONNX)", spec.name),
        },
        Err(e) => RerankerChoice {
            reranker: None,
            note: format!("reranker {} failed to load: {e}", spec.name),
        },
    }
}

#[cfg(not(feature = "onnx"))]
fn load_onnx_reranker(_data: &DataDir, spec: &ModelSpec) -> RerankerChoice {
    RerankerChoice {
        reranker: None,
        note: format!("reranker {} needs the `onnx` feature", spec.name),
    }
}

pub fn configured_model_id(cfg: &SearchConfig) -> Option<String> {
    match cfg.embedder.trim() {
        "off" => None,
        "fake" => Some(crate::embed::FAKE_MODEL_ID.to_string()),
        _ => spec_of(&cfg.model, ModelKind::Embedder).map(|s| s.name.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_pinned_to_a_revision() {
        let s = &MINILM_L6_V2;
        assert_eq!(
            s.url(&s.files[0]),
            "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/1110a243fdf4706b3f48f1d95db1a4f5529b4d41/onnx/model.onnx"
        );
    }

    #[test]
    fn auto_without_a_model_means_keyword_only() {
        let tmp = tempfile::tempdir().unwrap();
        let data = DataDir::new(tmp.path());
        let c = load_embedder(&data, &SearchConfig::default());
        assert!(c.embedder.is_none());
        assert!(c.note.contains("cmr models fetch"), "{}", c.note);
        let fake = load_embedder(
            &data,
            &SearchConfig {
                embedder: "fake".into(),
                ..Default::default()
            },
        );
        assert_eq!(fake.embedder.unwrap().model_id(), "fake-64");
    }

    #[test]
    fn verify_reports_a_bad_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let data = DataDir::new(tmp.path());
        let dir = model_dir(&data, &MINILM_L6_V2);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.onnx"), b"not a model").unwrap();
        std::fs::write(dir.join("vocab.txt"), b"x").unwrap();
        assert!(!is_installed(&data, &MINILM_L6_V2));
        assert!(verify(&data, &MINILM_L6_V2)
            .unwrap_err()
            .contains("expected"));
    }
}
