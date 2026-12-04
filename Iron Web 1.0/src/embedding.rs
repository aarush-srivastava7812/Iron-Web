use anyhow::{bail, ensure, Context, Result};
use fastembed::{
    InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles, UserDefinedEmbeddingModel,
};
use sha2::{Digest, Sha256};
use std::{env, fs, ops::Range, path::PathBuf};

pub const DIM: usize = 384;
const MAX_TOKENS: usize = 512;
const PASSAGE_TOKENS: usize = 448;
const BATCH: usize = 8;

pub struct Encoder {
    model: TextEmbedding,
    pub profile: String,
    pub device: String,
}

impl Encoder {
    pub fn token_count(&self, text: &str) -> Result<usize> {
        let mut tokenizer = self.model.tokenizer.clone();
        tokenizer.with_padding(None);
        tokenizer
            .with_truncation(None)
            .map_err(|err| anyhow::anyhow!("{err}"))?;
        Ok(tokenizer
            .encode(text, false)
            .map_err(|err| anyhow::anyhow!("{err}"))?
            .len())
    }
    pub fn open() -> Result<Self> {
        let directory =
            PathBuf::from(env::var("IRON_MODEL_DIR").unwrap_or_else(|_| "/opt/model".into()));
        let mut hash = Sha256::new();
        // Version the text formatting, pooling and normalization with the exact asset bytes.
        hash.update(b"iron-web:fastembed-5.2.0:cls:l2-f32:384:512:raw-text:v1");
        let mut read = |name: &str| {
            let bytes = fs::read(directory.join(name))
                .with_context(|| format!("reading {name} in {}", directory.display()))?;
            hash.update(name.as_bytes());
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(&bytes);
            Ok::<_, anyhow::Error>(bytes)
        };
        let files = TokenizerFiles {
            tokenizer_file: read("tokenizer.json")?,
            config_file: read("config.json")?,
            special_tokens_map_file: read("special_tokens_map.json")?,
            tokenizer_config_file: read("tokenizer_config.json")?,
        };
        let model =
            UserDefinedEmbeddingModel::new(read("model.onnx")?, files).with_pooling(Pooling::Cls);
        let profile = format!("bge-small-en-v1.5:{:x}", hash.finalize());
        let options = InitOptionsUserDefined::new().with_max_length(MAX_TOKENS);
        let device = env::var("IRON_DEVICE").unwrap_or_else(|_| "cpu".into());
        let options = match device.as_str() {
            "cpu" => options,
            "cuda" => {
                #[cfg(feature = "cuda")]
                {
                    options.with_execution_providers(vec![
                        ort::execution_providers::CUDAExecutionProvider::default()
                            .build()
                            .error_on_failure(),
                    ])
                }
                #[cfg(not(feature = "cuda"))]
                bail!("CUDA requires the GPU build");
            }
            _ => bail!("IRON_DEVICE must be cpu or cuda"),
        };
        let model = TextEmbedding::try_new_from_user_defined(model, options)?;
        Ok(Self {
            model,
            profile,
            device,
        })
    }

    pub fn embed(&mut self, texts: Vec<&str>) -> Result<Vec<Vec<f32>>> {
        ensure!(
            texts.iter().all(|text| !text.trim().is_empty()),
            "empty input"
        );
        let count = texts.len();
        let mut vectors = self.model.embed(texts, Some(BATCH))?;
        ensure!(vectors.len() == count, "unexpected embedding count");
        for vector in &mut vectors {
            let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
            ensure!(
                vector.len() == DIM && norm.is_finite() && norm > 0.0,
                "invalid embedding"
            );
            for value in vector {
                *value /= norm;
            }
        }
        Ok(vectors)
    }

    pub fn passages(&mut self, text: &str) -> Result<Vec<(Range<usize>, Vec<f32>)>> {
        let mut tokenizer = self.model.tokenizer.clone();
        tokenizer.with_padding(None);
        tokenizer
            .with_truncation(None)
            .map_err(|err| anyhow::anyhow!("{err}"))?;
        let encoded = tokenizer
            .encode(text, false)
            .map_err(|err| anyhow::anyhow!("{err}"))?;
        let ranges = passage_ranges(text, encoded.get_offsets());
        let vectors = self.embed(ranges.iter().map(|range| &text[range.clone()]).collect())?;
        Ok(ranges.into_iter().zip(vectors).collect())
    }
}

fn passage_ranges(text: &str, offsets: &[(usize, usize)]) -> Vec<Range<usize>> {
    let mut boundaries = vec![0];
    for chunk in offsets.chunks(PASSAGE_TOKENS).skip(1) {
        let start = chunk[0].0;
        // Tokenizers may emit overlapping byte offsets for some Unicode tokens.
        if text.is_char_boundary(start) && start > *boundaries.last().unwrap() && start < text.len()
        {
            boundaries.push(start);
        }
    }
    boundaries.push(text.len());
    boundaries
        .windows(2)
        .filter_map(|pair| {
            let range = pair[0]..pair[1];
            (!text[range.clone()].trim().is_empty()).then_some(range)
        })
        .collect()
}
