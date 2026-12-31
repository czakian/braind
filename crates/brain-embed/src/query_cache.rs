//! One bounded cache per loaded model. No query strings, documents, ranking
//! decisions or search results survive here. Pages of the same query and
//! simultaneous callers can share inference while reading the stores live.
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    future::Future,
    sync::{Arc, Mutex},
};
use tokio::sync::OnceCell;

const CAPACITY: usize = 32;
type Entry<T> = ([u8; 32], Arc<OnceCell<T>>);

pub(super) struct QueryCache<T>(Mutex<VecDeque<Entry<T>>>);

impl<T> Default for QueryCache<T> {
    fn default() -> Self {
        Self(Mutex::new(VecDeque::new()))
    }
}

impl<T: Clone> QueryCache<T> {
    pub(super) async fn get(
        &self,
        text: &str,
        run: impl Future<Output = crate::Result<T>>,
    ) -> crate::Result<T> {
        let key: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        let cell = {
            let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = entries.iter().position(|(k, _)| *k == key) {
                let entry = entries.remove(pos).expect("matched position");
                let value = entry.1.clone();
                entries.push_back(entry);
                value
            } else {
                if entries.len() == CAPACITY {
                    entries.pop_front();
                }
                let value = Arc::new(OnceCell::new());
                entries.push_back((key, value.clone()));
                value
            }
        };
        // Failures and cancelled requests leave the cell uninitialized.
        cell.get_or_try_init(|| run).await.cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn coalesces_identical_requests_and_retries_errors() {
        let c = QueryCache::default();
        let (a, b) = tokio::join!(
            biased;
            c.get("a", async { tokio::task::yield_now().await; Ok(1) }),
            c.get("a", async { panic!("duplicate inference") })
        );
        assert_eq!(a.unwrap(), b.unwrap());
        assert!(c
            .get("b", async {
                Err(crate::EmbedError::Backend("offline".into()))
            })
            .await
            .is_err());
        assert_eq!(c.get("b", async { Ok(2) }).await.unwrap(), 2);
        for i in 0..CAPACITY {
            c.get(&i.to_string(), async { Ok(3) }).await.unwrap();
        }
        assert_eq!(c.get("a", async { Ok(4) }).await.unwrap(), 4);
        assert_eq!(c.0.lock().unwrap().len(), CAPACITY);
    }

    #[tokio::test]
    async fn promotes_recent_hits_ahead_of_older_entries() {
        let c = QueryCache::default();
        assert_eq!(c.get("hot", async { Ok(10) }).await.unwrap(), 10);
        assert_eq!(c.get("cold", async { Ok(20) }).await.unwrap(), 20);
        // Touch "hot" so it moves past "cold" in recency order.
        assert_eq!(c.get("hot", async { Ok(99) }).await.unwrap(), 10);
        for i in 0..(CAPACITY - 1) {
            c.get(&format!("fill-{i}"), async { Ok(i) }).await.unwrap();
        }
        // "hot" remains cached; "cold" was evicted and recomputes.
        assert_eq!(c.get("hot", async { Ok(99) }).await.unwrap(), 10);
        assert_eq!(c.get("cold", async { Ok(21) }).await.unwrap(), 21);
    }
}
