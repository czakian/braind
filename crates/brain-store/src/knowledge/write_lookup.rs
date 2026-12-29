//! Avoid two full-history scans on every learn. The first duplicate-title
//! check reads four columns from the authoritative records table. Track
//! subsequent commits only while they form an unbroken sequence. An
//! interrupted append, a different writer or an unknown version forces a
//! rebuild. Title holders are still filtered against live shadow by callers.

use super::{column, Knowledge, RecordRow, Result};
use futures::TryStreamExt;
use lancedb::arrow::arrow_array::{Int64Array, StringArray};
use lancedb::query::{ExecutableQuery, QueryBase, Select};
use std::collections::HashMap;

type Versions = Vec<(String, String)>;

#[derive(Default)]
pub(super) struct Lookup {
    version: u64,
    index: Option<Index>,
}

#[derive(Default)]
struct Index {
    titles: HashMap<String, Versions>,
    revisions: HashMap<String, i64>,
    estimated_bytes: usize,
}

impl Index {
    fn add(&mut self, entity: &str, version: &str, title: &str, rev: i64) -> bool {
        // A large history falls back to the filtered Lance queries. Charge
        // for each row's strings, map entries and vector capacity.
        self.estimated_bytes += 320 + 2 * entity.len() + version.len() + title.len();
        if self.estimated_bytes > 16 * 1024 * 1024 {
            return false;
        }
        self.titles
            .entry(title.to_owned())
            .or_default()
            .push((entity.to_owned(), version.to_owned()));
        let max = self.revisions.entry(entity.to_owned()).or_default();
        *max = (*max).max(rev);
        true
    }

    async fn load(k: &Knowledge) -> Result<Option<Self>> {
        let mut rows = k
            .records
            .query()
            .select(Select::columns(&[
                "entity_id",
                "version_id",
                "title",
                "rev",
            ]))
            .execute()
            .await?;
        let mut index = Self::default();
        while let Some(batch) = rows.try_next().await.map_err(super::arrow_err)? {
            let entity = column::<StringArray>(&batch, "entity_id")?;
            let version = column::<StringArray>(&batch, "version_id")?;
            let title = column::<StringArray>(&batch, "title")?;
            let rev = column::<Int64Array>(&batch, "rev")?;
            for i in 0..batch.num_rows() {
                if !index.add(
                    entity.value(i),
                    version.value(i),
                    title.value(i),
                    rev.value(i),
                ) {
                    return Ok(None);
                }
            }
        }
        Ok(Some(index))
    }
}

impl Lookup {
    pub(super) async fn find(&mut self, k: &Knowledge, title: &str) -> Result<Option<Versions>> {
        let version = k.records_version().await?;
        if version == 0 {
            return Ok(None);
        }
        if self.version != version {
            let index = Index::load(k).await?;
            if k.records_version().await? != version {
                return Ok(None);
            }
            *self = Self { version, index };
        }
        Ok(self
            .index
            .as_ref()
            .map(|i| i.titles.get(title).cloned().unwrap_or_default()))
    }

    pub(super) fn revision(&self, version: u64, entity: &str) -> Option<i64> {
        let index = self.index.as_ref()?;
        (version == self.version).then(|| index.revisions.get(entity).copied().unwrap_or_default())
    }

    pub(super) fn append(&mut self, version: u64, rows: &[RecordRow]) {
        if !crate::revision_kernel::contiguous_commit(self.version, version) {
            *self = Self::default();
            return;
        }
        self.version = version;
        if let Some(index) = &mut self.index {
            for row in rows {
                if !index.add(&row.entity_id, &row.version_id, &row.title, row.rev) {
                    self.index = None;
                    break;
                }
            }
        }
    }
}
