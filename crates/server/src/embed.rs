//! Turns text into vectors for semantic search.
//!
//! Interactive requests always go first: background work embeds one small batch at a time and
//! only starts a batch while no interactive request is running and none has finished within the
//! last moments.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::Notify;
use tokio::time::Instant;

/// Number of dimensions of every vector; must match the `chunks.embedding` column.
pub const DIMENSIONS: usize = 1024;

/// Texts per request to the embedding service for interactive work.
const BATCH_SIZE: usize = 16;

/// Texts per request for background work. Small, so that an interactive request that arrives
/// meanwhile waits for at most one short batch.
pub const BACKGROUND_BATCH: usize = 8;

/// How long background work keeps still after the last interactive request; requests often
/// come in bursts.
const DEFAULT_QUIET: Duration = Duration::from_millis(1500);

#[derive(Debug, thiserror::Error)]
pub enum EmbedError {
    #[error("embedding service request failed: {0}")]
    Request(#[from] reqwest::Error),
    #[error("embedding service returned {got} vectors for {expected} texts")]
    Count { expected: usize, got: usize },
    #[error("embedding service returned {got} dimensions, expected {DIMENSIONS}")]
    Dimensions { got: usize },
}

#[derive(Debug, Clone)]
enum Backend {
    /// A Text Embeddings Inference service running BGE-M3.
    Tei {
        client: reqwest::Client,
        url: String,
    },
    /// Deterministic bag-of-words vectors for tests and offline development.
    /// Texts that share words get similar vectors; there is no real understanding.
    Hashing,
}

/// Source of embeddings, shared by interactive requests and background work.
#[derive(Debug, Clone)]
pub struct Embedder {
    backend: Backend,
    priority: Arc<Priority>,
}

/// Counts running interactive requests so that background work can step aside.
#[derive(Debug)]
struct Priority {
    active: AtomicUsize,
    last_finished: Mutex<Option<Instant>>,
    idle: Notify,
    quiet: Duration,
}

/// Marks an interactive request as running until dropped.
struct InteractiveGuard<'a>(&'a Priority);

impl Drop for InteractiveGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut last) = self.0.last_finished.lock() {
            *last = Some(Instant::now());
        }
        if self.0.active.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.idle.notify_waiters();
        }
    }
}

impl Priority {
    fn new(quiet: Duration) -> Self {
        Priority {
            active: AtomicUsize::new(0),
            last_finished: Mutex::new(None),
            idle: Notify::new(),
            quiet,
        }
    }

    fn enter(&self) -> InteractiveGuard<'_> {
        self.active.fetch_add(1, Ordering::SeqCst);
        InteractiveGuard(self)
    }

    /// Waits until no interactive request is running and the quiet period has passed.
    async fn wait_idle(&self) {
        loop {
            let notified = self.idle.notified();
            tokio::pin!(notified);
            // Register before checking, so that a request ending in between is not missed.
            notified.as_mut().enable();
            if self.active.load(Ordering::SeqCst) == 0 {
                let last = self.last_finished.lock().ok().and_then(|last| *last);
                let remaining =
                    last.map_or(Duration::ZERO, |at| self.quiet.saturating_sub(at.elapsed()));
                if remaining.is_zero() {
                    return;
                }
                tokio::time::sleep(remaining).await;
                continue;
            }
            notified.await;
        }
    }
}

#[derive(Serialize)]
struct TeiRequest<'a> {
    inputs: &'a [String],
    truncate: bool,
}

impl Embedder {
    pub fn tei(url: impl Into<String>) -> Result<Self, EmbedError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self::with_backend(Backend::Tei {
            client,
            url: url.into().trim_end_matches('/').to_owned(),
        }))
    }

    /// Word-hash vectors without a model, for tests and offline development.
    pub fn hashing() -> Self {
        Self::with_backend(Backend::Hashing)
    }

    fn with_backend(backend: Backend) -> Self {
        Embedder {
            backend,
            priority: Arc::new(Priority::new(DEFAULT_QUIET)),
        }
    }

    /// Sets how long background work waits after the last interactive request.
    pub fn with_quiet_period(self, quiet: Duration) -> Self {
        Embedder {
            backend: self.backend,
            priority: Arc::new(Priority::new(quiet)),
        }
    }

    /// Number of interactive requests running right now.
    pub fn interactive_requests(&self) -> usize {
        self.priority.active.load(Ordering::SeqCst)
    }

    /// Embeds texts for a request someone is waiting for. Background work holds back meanwhile.
    pub async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        let _guard = self.priority.enter();
        self.run(texts, BATCH_SIZE).await
    }

    /// Embeds texts for background work: waits until no interactive request is running, then
    /// sends one request per [`BACKGROUND_BATCH`] texts, checking again before each.
    pub async fn embed_background(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(BACKGROUND_BATCH) {
            self.priority.wait_idle().await;
            vectors.extend(self.run(batch, BACKGROUND_BATCH).await?);
        }
        Ok(vectors)
    }

    async fn run(&self, texts: &[String], batch_size: usize) -> Result<Vec<Vec<f32>>, EmbedError> {
        match &self.backend {
            Backend::Tei { client, url } => {
                let mut vectors = Vec::with_capacity(texts.len());
                for batch in texts.chunks(batch_size) {
                    let response: Vec<Vec<f32>> = client
                        .post(format!("{url}/embed"))
                        .json(&TeiRequest {
                            inputs: batch,
                            truncate: true,
                        })
                        .send()
                        .await?
                        .error_for_status()?
                        .json()
                        .await?;
                    if response.len() != batch.len() {
                        return Err(EmbedError::Count {
                            expected: batch.len(),
                            got: response.len(),
                        });
                    }
                    if let Some(bad) = response.iter().find(|v| v.len() != DIMENSIONS) {
                        return Err(EmbedError::Dimensions { got: bad.len() });
                    }
                    vectors.extend(response);
                }
                Ok(vectors)
            }
            Backend::Hashing => Ok(texts.iter().map(|t| hashing_vector(t)).collect()),
        }
    }
}

fn hashing_vector(text: &str) -> Vec<f32> {
    let mut vector = vec![0.0f32; DIMENSIONS];
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let word = word.to_lowercase();
        vector[fnv1a(word.as_bytes()) as usize % DIMENSIONS] += 1.0;
    }
    let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm == 0.0 {
        // A zero vector has no direction, and cosine distance would be undefined.
        vector[0] = 1.0;
    } else {
        vector.iter_mut().for_each(|v| *v /= norm);
    }
    vector
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cosine(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(x, y)| x * y).sum()
    }

    #[tokio::test]
    async fn hashing_vectors_are_normalized_and_deterministic() {
        let texts = vec!["Postgres stores vectors".to_owned(), String::new()];
        let first = Embedder::hashing().embed(&texts).await.unwrap();
        let second = Embedder::hashing().embed(&texts).await.unwrap();
        assert_eq!(first, second);
        for vector in &first {
            assert_eq!(vector.len(), DIMENSIONS);
            assert!((cosine(vector, vector) - 1.0).abs() < 1e-5);
        }
    }

    #[tokio::test]
    async fn shared_words_mean_closer_vectors() {
        let texts = vec![
            "postgres vector search".to_owned(),
            "vector search in postgres".to_owned(),
            "lunch menu for friday".to_owned(),
        ];
        let v = Embedder::hashing().embed(&texts).await.unwrap();
        assert!(cosine(&v[0], &v[1]) > cosine(&v[0], &v[2]));
    }

    #[tokio::test(start_paused = true)]
    async fn background_waits_for_interactive_requests_and_quiet_period() {
        let embedder = Embedder::hashing().with_quiet_period(Duration::from_secs(2));
        let guard = embedder.priority.enter();
        assert_eq!(embedder.interactive_requests(), 1);

        let background = {
            let embedder = embedder.clone();
            tokio::spawn(async move { embedder.embed_background(&["x".to_owned()]).await })
        };
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert!(
            !background.is_finished(),
            "ran during an interactive request"
        );

        drop(guard);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!background.is_finished(), "ran inside the quiet period");

        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(background.is_finished());
        assert_eq!(background.await.unwrap().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn background_runs_at_once_when_nothing_else_happens() {
        let embedder = Embedder::hashing();
        let texts: Vec<String> = (0..20).map(|i| format!("text {i}")).collect();
        let vectors =
            tokio::time::timeout(Duration::from_millis(10), embedder.embed_background(&texts))
                .await
                .expect("background work waited without reason")
                .unwrap();
        assert_eq!(vectors.len(), 20);
    }

    #[tokio::test]
    async fn interactive_requests_are_counted_only_while_running() {
        let embedder = Embedder::hashing();
        embedder.embed(&["a".to_owned()]).await.unwrap();
        assert_eq!(embedder.interactive_requests(), 0);
    }
}
