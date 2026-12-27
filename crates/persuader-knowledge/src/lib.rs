//! The knowledge database of persuader: passages of files and their vectors in an embedded
//! [LanceDB](https://lancedb.com), without a server.
//!
//! The files stay the original. A [`Collection`] holds the passages of a set of files and
//! follows them with [`Collection::sync`], which reads and embeds only new and changed files. So a
//! database can be deleted at any time and is built again.
//!
//! Several processes (terminals, editors, the desktop app) may use a database at the same time.
//! Readers never wait. Writers take a lock file for the moment of writing, not while they
//! embed; whoever comes second finds the file up to date and leaves it. The passages of a file
//! are replaced in one commit, so a search sees either the old or the new ones. Small files share a
//! commit, because each takes time.
//!
//! [`Collection::search`] looks for similar vectors and, in an index of all words, for the words of
//! the query. It returns both measures; how to weigh them is up to the caller.
//!
//! Vectors of different embedding models do not fit together, so every model has a table of its
//! own. LanceDB keeps the old version of what changed; [`Collection::sync`] removes versions older
//! than [`KEEP_VERSIONS`] whenever it writes.
//!
//! The functions block and may be called from any thread: LanceDB runs in a runtime of its own.
#![cfg(feature = "lancedb")]

use anyhow::{Context, Result, anyhow, bail};
use futures::TryStreamExt;
use lancedb::arrow::arrow_array::types::Float32Type;
use lancedb::arrow::arrow_array::{
    ArrayRef, FixedSizeListArray, Float32Array, Int64Array, RecordBatch, RecordBatchIterator,
    StringArray,
};
use lancedb::arrow::arrow_schema::{DataType, Field, Schema};
use lancedb::index::Index;
use lancedb::index::scalar::{FtsIndexBuilder, FullTextSearchQuery};
use lancedb::query::{ExecutableQuery, QueryBase, Select};
use lancedb::table::{CompactionOptions, OptimizeAction, OptimizeOptions};
use lancedb::{Connection, DistanceType, Table};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::runtime::Runtime;

/// How long the database keeps what was replaced or deleted. Searches of other processes that
/// are still running may read it.
pub const KEEP_VERSIONS: std::time::Duration = std::time::Duration::from_secs(60 * 60);
/// Passages that are written together. Every commit takes time, however small it is, but what is
/// not yet written is embedded again when the program ends.
const PASSAGES_PER_WRITE: usize = 256;
/// Most paths named in one condition.
const PATHS_PER_DELETE: usize = 200;
/// Column with everything that is searched for words. Tables of older versions have none.
const WORDS: &str = "words";
/// Most passages looked at for each word of a query. A word in more of them says little.
const PASSAGES_PER_WORD: usize = 1000;
const COLUMNS: [&str; 6] = ["id", "path", "line", "title", "text", "vector"];
/// LanceDB's futures are large; Windows and Tokio give threads less than this.
const STACK_BYTES: usize = 8 * 1024 * 1024;

/// State of a file, to notice changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    /// Nanoseconds since 1970, 0 when unknown.
    modified: i64,
    bytes: i64,
}

impl Stamp {
    pub fn new(modified: Option<SystemTime>, bytes: u64) -> Self {
        let modified = modified
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .and_then(|time| i64::try_from(time.as_nanos()).ok())
            .unwrap_or(0);
        Self {
            modified,
            bytes: i64::try_from(bytes).unwrap_or(i64::MAX),
        }
    }
}

/// A file whose passages a collection holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Name of the file in the collection.
    pub path: String,
    pub stamp: Stamp,
}

/// A piece of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    /// 1-based first line, 0 when the file has no lines.
    pub line: usize,
    pub title: String,
    pub text: String,
}

/// A passage found by [`Collection::search`].
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub path: String,
    pub passage: Passage,
    /// Cosine similarity to the query.
    pub similarity: f32,
    /// How well the words of the query match: the sum of their squared BM25 scores, 0 without a
    /// match. Squared, because otherwise a rare word is lost among the common ones of a question.
    pub words: f32,
}

/// A new or changed file, ready to be written.
struct Changed {
    source: Source,
    passages: Vec<Passage>,
    vectors: Vec<Vec<f32>>,
}

/// What [`Collection::sync`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Synced {
    /// Passages in the collection.
    pub passages: usize,
    /// Passages that were embedded because their file is new or changed.
    pub embedded: usize,
}

/// Turns files into passages and vectors, for [`Collection::sync`].
pub trait Reader {
    /// The passages of the file `path`; none when it has no text.
    fn read(&mut self, path: &str) -> Vec<Passage>;
    /// One vector for each passage of the file `path`, all of the same length.
    fn embed(&mut self, path: &str, passages: &[Passage]) -> Result<Vec<Vec<f32>>>;
}

/// The passages of a set of files, for one embedding model.
#[derive(Debug, Clone)]
pub struct Collection {
    dir: PathBuf,
    name: String,
    table: String,
}

impl Collection {
    /// The collection `name` (letters, digits, `-`, `_`, `.`) in the database directory `dir`, for
    /// vectors of `model`. Nothing is created before the first [`Self::sync`].
    pub fn new(dir: PathBuf, name: &str, model: &str) -> Result<Self> {
        let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        if name.is_empty() || !name.chars().all(valid) {
            bail!("`{name}` is no name for a collection");
        }
        Ok(Self {
            dir,
            name: name.to_string(),
            // The number changes with the columns.
            table: format!("{name}-{:016x}", hash(&format!("2 {model}"))),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Makes the collection match `sources`, the complete list of its files: reads and embeds
    /// new and changed ones, forgets those that are not listed. When it fails, the files done
    /// so far are kept.
    pub fn sync(&self, sources: &[Source], reader: &mut dyn Reader) -> Result<Synced> {
        let (known, indexed) = self.known()?;
        let listed: HashSet<&str> = sources.iter().map(|source| source.path.as_str()).collect();
        let gone: Vec<String> = known
            .keys()
            .filter(|path| !listed.contains(path.as_str()))
            .cloned()
            .collect();
        let mut result = Synced::default();
        // Without the index a program ended while it created the table.
        let mut written = !indexed;
        if !gone.is_empty() {
            self.forget(gone)?;
            written = true;
        }
        let mut changed = Vec::new();
        let mut waiting = 0;
        let mut failed = None;
        for source in sources {
            if known.get(&source.path) == Some(&source.stamp) {
                continue;
            }
            let mut passages = reader.read(&source.path);
            passages.retain(|passage| !passage.text.is_empty());
            let embedded = passages.len();
            if passages.is_empty() {
                // Remembers the stamp, or the file would be read again each time.
                passages.push(Passage {
                    line: 0,
                    title: source.path.clone(),
                    text: String::new(),
                });
            }
            let vectors = match reader.embed(&source.path, &passages) {
                Ok(vectors) => vectors,
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            };
            result.embedded += embedded;
            waiting += passages.len();
            changed.push(Changed {
                source: source.clone(),
                passages,
                vectors,
            });
            if waiting >= PASSAGES_PER_WRITE {
                self.replace(std::mem::take(&mut changed))?;
                waiting = 0;
                written = true;
            }
        }
        if !changed.is_empty() {
            self.replace(changed)?;
            written = true;
        }
        if written {
            // Only saves time and space, and is tried again after the next change.
            let _ = self.tidy();
        }
        if let Some(error) = failed {
            return Err(error);
        }
        result.passages = self.count()?;
        Ok(result)
    }

    /// The `limit` passages most similar to `vector` and the `limit` that best match `words`
    /// (lowercase, only letters and digits), without order. With `within` only in files whose
    /// path begins with one of these texts.
    pub fn search(
        &self,
        vector: &[f32],
        words: &[String],
        limit: usize,
        within: Option<&[String]>,
    ) -> Result<Vec<Found>> {
        if limit == 0 || within.is_some_and(<[String]>::is_empty) {
            return Ok(Vec::new());
        }
        let condition = condition(within);
        let (vector, words) = (vector.to_vec(), words.to_vec());
        let this = self.clone();
        self.run(async move {
            let Some(table) = this.open().await? else {
                return Ok(Vec::new());
            };
            let matches = matches(&table, &words, &condition).await?;
            let batches: Vec<RecordBatch> = table
                .query()
                .nearest_to(vector.as_slice())?
                .distance_type(DistanceType::Cosine)
                .only_if(&condition)
                .select(Select::columns(&COLUMNS))
                .limit(limit)
                .execute()
                .await?
                .try_collect()
                .await?;
            let mut found = HashMap::new();
            for batch in &batches {
                found_in(batch, &vector, &matches, &mut found)?;
            }
            let mut best: Vec<(&String, f32)> = matches.iter().map(|(id, m)| (id, *m)).collect();
            best.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            let missing: Vec<String> = best
                .iter()
                .take(limit)
                .filter(|(id, _)| !found.contains_key(*id))
                .map(|(id, _)| quoted(id))
                .collect();
            for ids in missing.chunks(PATHS_PER_DELETE) {
                let batches: Vec<RecordBatch> = table
                    .query()
                    .only_if(format!("id IN ({})", ids.join(", ")))
                    .select(Select::columns(&COLUMNS))
                    .execute()
                    .await?
                    .try_collect()
                    .await?;
                for batch in &batches {
                    found_in(batch, &vector, &matches, &mut found)?;
                }
            }
            Ok(found.into_values().collect())
        })
    }

    /// Number of passages.
    fn count(&self) -> Result<usize> {
        let this = self.clone();
        self.run(async move {
            Ok(match this.open().await? {
                Some(table) => table.count_rows(Some("text != ''".to_string())).await?,
                None => 0,
            })
        })
    }

    /// The files in the collection, and whether their words are indexed.
    fn known(&self) -> Result<(HashMap<String, Stamp>, bool)> {
        let this = self.clone();
        self.run(async move {
            match this.open().await? {
                Some(table) => Ok((
                    stamps(&table, "number = 0").await?,
                    is_indexed(&table).await?,
                )),
                None => Ok((HashMap::new(), true)),
            }
        })
    }

    /// Replaces what the collection has of these files, except where another process was faster.
    fn replace(&self, mut files: Vec<Changed>) -> Result<()> {
        // Checked before the lock is taken.
        check(&files)?;
        let _lock = self.lock()?;
        let this = self.clone();
        self.run(async move {
            let Some(table) = this.open().await? else {
                let connection = this.connect().await?;
                this.drop_old_tables(&connection).await;
                let table = connection
                    .create_table(&this.table, batch(&files)?)
                    .execute()
                    .await?;
                index_words(&table).await?;
                return Ok(());
            };
            let of_files = |files: &[Changed]| {
                let paths: Vec<String> = files.iter().map(|f| quoted(&f.source.path)).collect();
                format!("path IN ({})", paths.join(", "))
            };
            let condition = format!("number = 0 AND {}", of_files(&files));
            let current = stamps(&table, &condition).await?;
            files.retain(|file| current.get(&file.source.path) != Some(&file.source.stamp));
            if files.is_empty() {
                return Ok(());
            }
            let batch = batch(&files)?;
            let schema = batch.schema();
            let mut merge = table.merge_insert(&["id"]);
            merge
                .when_matched_update_all(None)
                .when_not_matched_insert_all()
                .when_not_matched_by_source_delete(Some(of_files(&files)));
            merge
                .execute(Box::new(RecordBatchIterator::new([Ok(batch)], schema)))
                .await?;
            Ok(())
        })
    }

    /// Deletes files from the tables of all models: a deleted document must not live on in the
    /// table of a model that is no longer used.
    fn forget(&self, paths: Vec<String>) -> Result<()> {
        let _lock = self.lock()?;
        let this = self.clone();
        self.run(async move {
            let connection = this.connect().await?;
            for name in connection.table_names().execute().await? {
                if !this.owns(&name) {
                    continue;
                }
                let table = connection.open_table(name).execute().await?;
                for paths in paths.chunks(PATHS_PER_DELETE) {
                    let list: Vec<String> = paths.iter().map(|path| quoted(path)).collect();
                    let condition = format!("path IN ({})", list.join(", "));
                    table.delete(condition.as_str()).await?;
                }
            }
            Ok(())
        })
    }

    /// Whether a table is one of this collection, for any model.
    fn owns(&self, table: &str) -> bool {
        table
            .strip_prefix(&self.name)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|rest| rest.len() == 16 && rest.chars().all(|c| c.is_ascii_hexdigit()))
    }

    /// Drops the tables of older versions, which nobody searches any more. When that fails they
    /// only take space.
    async fn drop_old_tables(&self, connection: &Connection) {
        let names = connection.table_names().execute().await;
        for name in names.unwrap_or_default() {
            if !self.owns(&name) {
                continue;
            }
            let Ok(table) = connection.open_table(&name).execute().await else {
                continue;
            };
            let schema = table.schema().await;
            if schema.is_ok_and(|schema| schema.field_with_name(WORDS).is_err()) {
                let _ = connection.drop_table(&name, &[]).await;
            }
        }
    }

    /// Joins the small files that changes leave behind, adds new passages to the index of words
    /// (until then a search reads them one by one) and removes old versions.
    fn tidy(&self) -> Result<()> {
        let _lock = self.lock()?;
        let this = self.clone();
        self.run(async move {
            let Some(table) = this.open().await? else {
                return Ok(());
            };
            if !is_indexed(&table).await? {
                index_words(&table).await?;
            }
            table
                .optimize(OptimizeAction::Compact {
                    options: CompactionOptions::default(),
                    remap_options: None,
                })
                .await?;
            table
                .optimize(OptimizeAction::Index(OptimizeOptions::default()))
                .await?;
            table
                .optimize(OptimizeAction::Prune {
                    older_than: Some(lancedb::table::Duration::from_std(KEEP_VERSIONS)?),
                    delete_unverified: Some(false),
                    error_if_tagged_old_versions: None,
                })
                .await?;
            Ok(())
        })
    }

    /// Held while writing. The empty lock file stays: another process may be waiting for it.
    fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("could not create {}", self.dir.display()))?;
        let path = self.dir.join(format!("{}.lock", self.name));
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("could not open {}", path.display()))?;
        file.lock()
            .with_context(|| format!("could not lock {}", path.display()))?;
        Ok(file)
    }

    async fn connect(&self) -> Result<Connection> {
        let dir = self
            .dir
            .to_str()
            .context("the path of the database is not valid Unicode")?;
        Ok(lancedb::connect(dir).execute().await?)
    }

    /// The table in its newest version, `None` before the first [`Self::sync`].
    async fn open(&self) -> Result<Option<Table>> {
        if !self.dir.is_dir() {
            return Ok(None);
        }
        match self
            .connect()
            .await?
            .open_table(&self.table)
            .execute()
            .await
        {
            Ok(table) => Ok(Some(table)),
            Err(lancedb::Error::TableNotFound { .. }) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Runs `work` in the runtime of the database and waits for it.
    fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
        let runtime = RUNTIME.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("knowledge")
                .thread_stack_size(STACK_BYTES)
                .enable_all()
                .build()
                .ok()
        });
        let runtime = runtime
            .as_ref()
            .context("could not start the runtime of the knowledge database")?;
        // `Runtime::block_on` would panic on a thread that already drives a runtime.
        let (sender, receiver) = mpsc::sync_channel(1);
        runtime.spawn(async move {
            let _ = sender.send(work.await);
        });
        receiver
            .recv()
            .map_err(|_| anyhow!("LanceDB panicked"))
            .flatten()
            .with_context(|| {
                format!(
                    "knowledge database {} (delete the directory to build it again)",
                    self.dir.display()
                )
            })
    }
}

/// State of the files whose rows match `condition`.
async fn stamps(table: &Table, condition: &str) -> Result<HashMap<String, Stamp>> {
    let batches: Vec<RecordBatch> = table
        .query()
        .only_if(condition)
        .select(Select::columns(&["path", "modified", "bytes"]))
        .execute()
        .await?
        .try_collect()
        .await?;
    let mut stamps = HashMap::new();
    for batch in &batches {
        let paths = column::<StringArray>(batch, "path")?;
        let modified = column::<Int64Array>(batch, "modified")?;
        let bytes = column::<Int64Array>(batch, "bytes")?;
        for row in 0..batch.num_rows() {
            let stamp = Stamp {
                modified: modified.value(row),
                bytes: bytes.value(row),
            };
            stamps.insert(paths.value(row).to_string(), stamp);
        }
    }
    Ok(stamps)
}

/// Creates the index of words.
async fn index_words(table: &Table) -> Result<()> {
    // Names and numbers are to be found as they are, in any language.
    let index = FtsIndexBuilder::default()
        .stem(false)
        .remove_stop_words(false)
        .ascii_folding(false);
    table
        .create_index(&[WORDS], Index::FTS(index))
        .execute()
        .await?;
    Ok(())
}

async fn is_indexed(table: &Table) -> Result<bool> {
    Ok(!table.list_indices().await?.is_empty())
}

/// What a passage must meet to be found: a file without text has an empty one.
fn condition(within: Option<&[String]>) -> String {
    let text = "text != ''";
    let Some(within) = within else {
        return text.to_string();
    };
    let paths: Vec<String> = within
        .iter()
        .map(|start| format!("starts_with(path, {})", quoted(start)))
        .collect();
    format!("{text} AND ({})", paths.join(" OR "))
}

/// [`Found::words`] of the passages that meet `condition` and contain any of `words`, by id.
async fn matches(table: &Table, words: &[String], condition: &str) -> Result<HashMap<String, f32>> {
    let mut matches: HashMap<String, f32> = HashMap::new();
    if !is_indexed(table).await? {
        return Ok(matches);
    }
    let searches = words.iter().map(|word| async move {
        let batches: Vec<RecordBatch> = table
            .query()
            .full_text_search(FullTextSearchQuery::new(word.clone()))
            .only_if(condition)
            .select(Select::columns(&["id", "_score"]))
            .limit(PASSAGES_PER_WORD)
            .execute()
            .await?
            .try_collect()
            .await?;
        Ok::<_, anyhow::Error>(batches)
    });
    for batches in futures::future::try_join_all(searches).await? {
        for batch in &batches {
            let ids = column::<StringArray>(batch, "id")?;
            let scores = column::<Float32Array>(batch, "_score")?;
            for row in 0..batch.num_rows() {
                *matches.entry(ids.value(row).to_string()).or_default() +=
                    scores.value(row).powi(2);
            }
        }
    }
    Ok(matches)
}

/// Adds the rows of a search result to `found`, by id.
fn found_in(
    batch: &RecordBatch,
    query: &[f32],
    matches: &HashMap<String, f32>,
    found: &mut HashMap<String, Found>,
) -> Result<()> {
    let ids = column::<StringArray>(batch, "id")?;
    let paths = column::<StringArray>(batch, "path")?;
    let lines = column::<Int64Array>(batch, "line")?;
    let titles = column::<StringArray>(batch, "title")?;
    let texts = column::<StringArray>(batch, "text")?;
    let vectors = column::<FixedSizeListArray>(batch, "vector")?;
    for row in 0..batch.num_rows() {
        let vector = vectors.value(row);
        let vector = vector
            .as_any()
            .downcast_ref::<Float32Array>()
            .context("the table has no usable vectors")?;
        let id = ids.value(row).to_string();
        let passage = Found {
            path: paths.value(row).to_string(),
            passage: Passage {
                line: usize::try_from(lines.value(row)).unwrap_or(0),
                title: titles.value(row).to_string(),
                text: texts.value(row).to_string(),
            },
            similarity: cosine(query, vector.values()),
            words: matches.get(&id).copied().unwrap_or(0.0),
        };
        found.insert(id, passage);
    }
    Ok(())
}

/// 0 for a zero vector, whose similarity is undefined.
fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot = |a: &[f32], b: &[f32]| -> f32 { a.iter().zip(b).map(|(x, y)| x * y).sum() };
    let score = dot(a, b) / (dot(a, a).sqrt() * dot(b, b).sqrt());
    if score.is_finite() { score } else { 0.0 }
}

fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T> {
    batch
        .column_by_name(name)
        .and_then(|column| column.as_any().downcast_ref())
        .with_context(|| format!("the table has no usable column `{name}`"))
}

/// Whether there is one vector of the same length for each passage. Returns the length.
fn check(files: &[Changed]) -> Result<usize> {
    for file in files {
        if file.vectors.len() != file.passages.len() {
            bail!(
                "the embedding model returned {} vectors for {} texts",
                file.vectors.len(),
                file.passages.len()
            );
        }
    }
    let mut vectors = files.iter().flat_map(|file| &file.vectors);
    let size = vectors.next().map_or(0, Vec::len);
    if size == 0 || vectors.any(|vector| vector.len() != size) {
        bail!("the embedding model returned vectors of different or no length");
    }
    Ok(size)
}

/// The rows of files, one for each passage.
fn batch(files: &[Changed]) -> Result<RecordBatch> {
    let size = i32::try_from(check(files)?)?;
    let item = Arc::new(Field::new("item", DataType::Float32, true));
    let schema = Schema::new(vec![
        // Path and number: the key when a file is replaced.
        Field::new("id", DataType::Utf8, false),
        Field::new("path", DataType::Utf8, false),
        // Counts the passages of a file from 0.
        Field::new("number", DataType::Int64, false),
        Field::new("modified", DataType::Int64, false),
        Field::new("bytes", DataType::Int64, false),
        Field::new("line", DataType::Int64, false),
        Field::new("title", DataType::Utf8, false),
        Field::new("text", DataType::Utf8, false),
        Field::new(WORDS, DataType::Utf8, false),
        Field::new("vector", DataType::FixedSizeList(item, size), true),
    ]);
    let rows: Vec<(&Source, i64, &Passage)> = files
        .iter()
        .flat_map(|file| {
            let numbered = (0..).zip(&file.passages);
            numbered.map(|(number, passage)| (&file.source, number, passage))
        })
        .collect();
    let vectors = files
        .iter()
        .flat_map(|file| &file.vectors)
        .map(|vector| Some(vector.iter().copied().map(Some)));
    let numbers = |of: fn(&(&Source, i64, &Passage)) -> i64| {
        Arc::new(Int64Array::from_iter_values(rows.iter().map(of)))
    };
    let columns: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from_iter_values(
            rows.iter()
                .map(|(source, number, _)| format!("{}#{number}", source.path)),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|(source, ..)| &source.path),
        )),
        numbers(|(_, number, _)| *number),
        numbers(|(source, ..)| source.stamp.modified),
        numbers(|(source, ..)| source.stamp.bytes),
        numbers(|(_, _, passage)| passage.line as i64),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|(_, _, passage)| &passage.title),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|(_, _, passage)| &passage.text),
        )),
        Arc::new(StringArray::from_iter_values(rows.iter().map(
            |(source, _, passage)| match passage.text.as_str() {
                "" => String::new(),
                text => format!("{}\n{}\n{text}", source.path, passage.title),
            },
        ))),
        Arc::new(FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(vectors, size)),
    ];
    Ok(RecordBatch::try_new(Arc::new(schema), columns)?)
}

/// `text` as a string in a condition.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// FNV-1a; the hasher of std may change between Rust versions.
fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Files in memory; the vector of a passage counts its letters `a` and `b`.
    #[derive(Default)]
    struct Files {
        texts: HashMap<String, (u64, Vec<&'static str>)>,
        read: Vec<String>,
        /// The model fails from this file on.
        fail: Option<&'static str>,
    }

    impl Files {
        fn set(&mut self, path: &str, version: u64, passages: &[&'static str]) {
            self.texts
                .insert(path.to_string(), (version, passages.to_vec()));
        }

        fn sources(&self) -> Vec<Source> {
            let mut sources: Vec<Source> = self
                .texts
                .iter()
                .map(|(path, (version, _))| Source {
                    path: path.clone(),
                    stamp: Stamp::new(None, *version),
                })
                .collect();
            sources.sort_by(|a, b| a.path.cmp(&b.path));
            sources
        }

        fn sync(&mut self, collection: &Collection) -> Result<Synced> {
            collection.sync(&self.sources(), self)
        }
    }

    impl Reader for Files {
        fn read(&mut self, path: &str) -> Vec<Passage> {
            self.read.push(path.to_string());
            let texts = &self.texts[path].1;
            let passage = |(index, text): (usize, &&str)| Passage {
                line: index + 1,
                title: format!("part {index}"),
                text: text.to_string(),
            };
            texts.iter().enumerate().map(passage).collect()
        }

        fn embed(&mut self, path: &str, passages: &[Passage]) -> Result<Vec<Vec<f32>>> {
            if self.fail.is_some_and(|fail| path >= fail) {
                bail!("model not downloaded");
            }
            let count = |text: &str, letter| text.matches(letter).count() as f32;
            Ok(passages
                .iter()
                .map(|passage| vec![count(&passage.text, 'a'), count(&passage.text, 'b')])
                .collect())
        }
    }

    fn nearest(collection: &Collection, vector: &[f32], limit: usize) -> Vec<Found> {
        let mut found = collection.search(vector, &[], limit, None).unwrap();
        found.sort_by(|a, b| b.similarity.total_cmp(&a.similarity));
        found
    }

    fn texts(found: &[Found]) -> Vec<&str> {
        found.iter().map(|hit| hit.passage.text.as_str()).collect()
    }

    #[test]
    fn a_search_can_be_limited_to_folders() {
        let temp = tempfile::tempdir().unwrap();
        let docs = Collection::new(temp.path().join("db"), "docs", "m").unwrap();
        let mut files = Files::default();
        files.set("docs/bob's_%/x.md", 1, &["ab", "bbb"]);
        files.set("docs/bob's_%2/x.md", 1, &["aaa"]);
        files.set("docs/other/x.md", 1, &["aaa invoice", "a"]);
        files.sync(&docs).unwrap();
        let words = ["invoice".to_string()];
        let within = |within: &[&str], limit| {
            let within: Vec<String> = within.iter().map(|path| path.to_string()).collect();
            let found = docs.search(&[1.0, 0.0], &words, limit, Some(&within));
            let mut found: Vec<String> = found
                .unwrap()
                .into_iter()
                .map(|hit| hit.passage.text)
                .collect();
            found.sort();
            found
        };
        // The better ones elsewhere take no place, neither by meaning nor by words.
        assert_eq!(within(&["docs/bob's_%/"], 1), ["ab"]);
        assert_eq!(within(&["docs/bob's_%/"], 9), ["ab", "bbb"]);
        let both = within(&["docs/bob's_%/", "docs/other/"], 9);
        assert_eq!(both, ["a", "aaa invoice", "ab", "bbb"]);
        assert!(within(&["docs/none/"], 9).is_empty());
        assert!(within(&[], 9).is_empty());
    }

    #[test]
    fn follows_the_files_and_reads_only_changes() {
        let temp = tempfile::tempdir().unwrap();
        // Characters that mean something in URLs and conditions.
        let dir = temp.path().join("Jörg's data #1 %20");
        let docs = Collection::new(dir.clone(), "docs", "m").unwrap();
        assert_eq!(nearest(&docs, &[1.0, 0.0], 5), []);
        assert!(!dir.exists());

        let mut files = Files::default();
        files.set("it's.md", 1, &["aaa", "bbb", "ab"]);
        files.set("empty.pdf", 1, &[]);
        let synced = files.sync(&docs).unwrap();
        assert_eq!((synced.passages, synced.embedded), (3, 3));
        let found = nearest(&docs, &[1.0, 0.0], 2);
        assert_eq!(texts(&found), ["aaa", "ab"]);
        assert_eq!(
            (found[0].path.as_str(), found[0].passage.line),
            ("it's.md", 1)
        );
        assert_eq!(found[0].passage.title, "part 0");
        assert!(
            (found[0].similarity - 1.0).abs() < 1e-5,
            "{}",
            found[0].similarity
        );
        assert!((found[1].similarity - 0.5f32.sqrt()).abs() < 1e-5);

        // Another process finds everything done, also the file without text.
        files.read.clear();
        let docs = Collection::new(dir, "docs", "m").unwrap();
        assert_eq!(files.sync(&docs).unwrap().embedded, 0);
        assert!(files.read.is_empty());

        // Fewer passages than before, and a new file.
        files.set("it's.md", 2, &["b"]);
        files.set("new.md", 1, &["aab"]);
        assert_eq!(files.sync(&docs).unwrap().passages, 2);
        assert_eq!(files.read, ["it's.md", "new.md"]);
        let found = nearest(&docs, &[1.0, 0.0], 10);
        assert_eq!(texts(&found), ["aab", "b"]);

        files.texts.remove("it's.md");
        assert_eq!(files.sync(&docs).unwrap().passages, 1);
        assert_eq!(texts(&nearest(&docs, &[0.0, 1.0], 10)), ["aab"]);
    }

    #[test]
    fn collections_and_models_are_separate_but_deleted_files_leave_all_models() {
        let temp = tempfile::tempdir().unwrap();
        let open = |name, model| Collection::new(temp.path().into(), name, model).unwrap();
        let (docs, agent) = (open("docs", "m"), open("agent-docs", "m"));
        let other = open("docs", "n");
        let mut files = Files::default();
        files.set("x.md", 1, &["a"]);
        for collection in [&docs, &agent, &other] {
            assert_eq!(files.sync(collection).unwrap().embedded, 1);
        }
        files.texts.clear();
        files.sync(&docs).unwrap();
        assert_eq!(docs.count().unwrap(), 0);
        assert_eq!(other.count().unwrap(), 0);
        assert_eq!(agent.count().unwrap(), 1);
        assert!(Collection::new(temp.path().into(), "../x", "m").is_err());
    }

    #[test]
    fn a_failing_model_keeps_what_was_there() {
        let temp = tempfile::tempdir().unwrap();
        let docs = Collection::new(temp.path().into(), "docs", "m").unwrap();
        let mut files = Files::default();
        files.set("x.md", 1, &["a"]);
        files.sync(&docs).unwrap();
        files.fail = Some("x.md");
        files.set("x.md", 2, &["b"]);
        files.set("before.md", 1, &["ab"]);
        assert!(files.sync(&docs).is_err());
        // What was done before the failure is kept, too.
        assert_eq!(texts(&nearest(&docs, &[1.0, 0.0], 5)), ["a", "ab"]);
        files.fail = None;
        files.texts.remove("before.md");
        files.sync(&docs).unwrap();
        assert_eq!(texts(&nearest(&docs, &[1.0, 0.0], 5)), ["b"]);
    }

    #[test]
    fn many_files_are_written_in_several_steps() {
        let temp = tempfile::tempdir().unwrap();
        let docs = Collection::new(temp.path().into(), "docs", "m").unwrap();
        let mut files = Files::default();
        for file in 0..PASSAGES_PER_WRITE {
            files.set(&format!("{file:03}.md"), 1, &["a", "b"]);
        }
        let count = 2 * PASSAGES_PER_WRITE;
        let synced = files.sync(&docs).unwrap();
        assert_eq!((synced.passages, synced.embedded), (count, count));
        // Of two changed files one has fewer passages now.
        files.set("000.md", 2, &["ab"]);
        files.set("255.md", 2, &["ab", "ab"]);
        assert_eq!(files.sync(&docs).unwrap().passages, count - 1);
        let found = nearest(&docs, &[1.0, 1.0], 4);
        assert_eq!(texts(&found)[..3], ["ab", "ab", "ab"]);
        assert_eq!(files.sync(&docs).unwrap().embedded, 0);
    }

    #[test]
    fn words_are_found_wherever_the_vectors_point() {
        let temp = tempfile::tempdir().unwrap();
        let docs = Collection::new(temp.path().into(), "docs", "m").unwrap();
        let mut files = Files::default();
        for file in 0..20 {
            files.set(&format!("{file}.md"), 1, &["aaa and more"]);
        }
        files.set("errors.md", 1, &["bbb and ORA-01555, Größe"]);
        files.set("empty.pdf", 1, &[]);
        files.sync(&docs).unwrap();
        let search = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
            let mut found = docs.search(&[1.0, 0.0], &words, 2, None).unwrap();
            found.sort_by(|a, b| b.words.total_cmp(&a.words));
            found
        };
        for word in ["01555", "größe", "errors"] {
            let found = search(&[word]);
            assert_eq!(found[0].path, "errors.md", "{word}");
            assert!(found[0].words > 1.0 && found[0].similarity < 0.5);
            assert_eq!((found.len(), found[1].words), (3, 0.0));
        }
        // A rare word counts more than a common one, and words that nobody uses do no harm.
        let common = search(&["and"])[0].words;
        assert!(search(&["01555"])[0].words > 10.0 * common);
        assert_eq!(search(&["missing", "it's"]).len(), 2);
        assert!(search(&["empty"]).iter().all(|hit| hit.words == 0.0));

        // An index that is missing is created with the next sync.
        let this = docs.clone();
        docs.run(async move {
            let table = this.open().await?.context("no table")?;
            let name = table.list_indices().await?[0].name.clone();
            Ok(table.drop_index(&name).await?)
        })
        .unwrap();
        assert_eq!(search(&["01555"])[0].words, 0.0);
        assert_eq!(files.sync(&docs).unwrap().embedded, 0);
        assert!(search(&["01555"])[0].words > 1.0);

        // New, changed and deleted files, also those not yet in the index.
        files.set("new.md", 1, &["bbb 4711"]);
        files.set("errors.md", 2, &["bbb solved"]);
        files.sync(&docs).unwrap();
        assert_eq!(search(&["4711"])[0].path, "new.md");
        assert_eq!(search(&["01555"])[0].words, 0.0);
        files.texts.remove("new.md");
        files.sync(&docs).unwrap();
        assert_eq!(search(&["4711"])[0].words, 0.0);
    }

    #[test]
    fn tables_without_words_are_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let docs = Collection::new(temp.path().into(), "docs", "m").unwrap();
        let (old, other) = (format!("docs-{:016x}", 1), format!("agent-{:016x}", 1));
        let names = |docs: &Collection| {
            let this = docs.clone();
            docs.run(async move { Ok(this.connect().await?.table_names().execute().await?) })
        };
        for name in [old, other.clone()] {
            let this = docs.clone();
            docs.run(async move {
                let field = Field::new("text", DataType::Utf8, false);
                let column: ArrayRef = Arc::new(StringArray::from_iter_values(["a"]));
                let batch = RecordBatch::try_new(Schema::new(vec![field]).into(), vec![column])?;
                let connection = this.connect().await?;
                connection.create_table(name, batch).execute().await?;
                Ok(())
            })
            .unwrap();
        }
        let mut files = Files::default();
        files.set("x.md", 1, &["a"]);
        files.sync(&docs).unwrap();
        assert_eq!(names(&docs).unwrap(), [other, docs.table.clone()]);
    }

    #[test]
    fn a_damaged_database_is_an_error_that_names_the_directory() {
        let temp = tempfile::tempdir().unwrap();
        let docs = Collection::new(temp.path().into(), "docs", "m").unwrap();
        let mut files = Files::default();
        files.set("x.md", 1, &["a"]);
        files.sync(&docs).unwrap();
        let data = temp
            .path()
            .join(format!("{}.lance", docs.table))
            .join("data");
        for entry in fs::read_dir(data).unwrap() {
            fs::write(entry.unwrap().path(), "damaged").unwrap();
        }
        let error = format!("{:#}", docs.search(&[1.0, 0.0], &[], 5, None).unwrap_err());
        assert!(error.contains(&*temp.path().to_string_lossy()), "{error}");
    }

    #[test]
    fn writers_at_the_same_time_leave_every_passage_once() {
        let temp = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let docs = Collection::new(temp.path().into(), "docs", "m").unwrap();
                    for version in 1..4 {
                        let mut files = Files::default();
                        for file in 0..5 {
                            files.set(&format!("{file}.md"), version, &["a", "b"]);
                        }
                        files.sync(&docs).unwrap();
                    }
                });
            }
        });
        let docs = Collection::new(temp.path().into(), "docs", "m").unwrap();
        assert_eq!(nearest(&docs, &[1.0, 0.0], 100).len(), 10);
    }

    #[test]
    fn works_inside_a_runtime() {
        let temp = tempfile::tempdir().unwrap();
        let docs = Collection::new(temp.path().into(), "docs", "m").unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let mut files = Files::default();
            files.set("x.md", 1, &["a"]);
            assert_eq!(files.sync(&docs).unwrap().passages, 1);
        });
    }
}
