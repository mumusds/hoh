#[cfg(debug_assertions)]
pub(super) mod fixtures;
mod gc;
mod roots;
// Derived object metadata and lifecycle jobs on the sole database writer.
#[cfg(debug_assertions)]
use super::ArtifactRow;
use super::{PersistError, Reader, Store, sqlite_error, writer};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone)]
pub struct ArtifactInfo {
    pub sha256: String,
    pub path: String,
    pub bytes: u64,
    pub mime: String,
    pub collected: bool,
    pub text_kind: Option<String>,
}

pub(super) enum Request {
    Metadata {
        sha: String,
        bytes: u64,
        text: bool,
    },
    #[cfg(debug_assertions)]
    Register(Vec<ArtifactRow>),
}

impl Reader {
    pub fn artifact(&self, id: &str) -> Result<Option<ArtifactInfo>, PersistError> {
        // GC only deletes canonical objects. A retained raw log at another registered path is a distinct artifact,
        // even when its digest once existed in the managed tree and that canonical path still has a tombstone.
        self.conn.query_row("SELECT a.sha256,a.path,a.bytes,a.mime,t.object_sha256 IS NOT NULL,m.text_kind FROM artifacts a LEFT JOIN ui_object_tombstones t ON t.object_sha256=a.sha256 AND a.path=('.hoh/objects/sha256/' || substr(a.sha256,1,2) || '/' || a.sha256) LEFT JOIN ui_object_metadata m ON m.object_sha256=a.sha256 WHERE a.artifact_id=?1", [id], |r| {
            Ok(ArtifactInfo { sha256:r.get(0)?,path:r.get(1)?,bytes:r.get::<_,i64>(2)? as u64,mime:r.get(3)?,collected:r.get(4)?,text_kind:r.get(5)? })
        }).optional().map_err(sqlite_error)
    }
}
impl Store {
    pub async fn record_object_metadata(
        &self,
        sha: String,
        bytes: u64,
        text: bool,
    ) -> Result<(), PersistError> {
        self.writer
            .object_lifecycle(Request::Metadata { sha, bytes, text })
            .await
    }
    /// Fixture setup through the real writer, with no roots added by registration itself.
    #[cfg(debug_assertions)]
    pub async fn debug_register_artifacts(
        &self,
        rows: Vec<ArtifactRow>,
    ) -> Result<(), PersistError> {
        self.writer.object_lifecycle(Request::Register(rows)).await
    }
}

pub(super) fn apply(
    conn: &mut Connection,
    request: Request,
    ctx: &writer::Ctx<'_>,
) -> Result<(), PersistError> {
    let tx = writer::begin(conn, ctx)?;
    match request {
        Request::Metadata { sha, bytes, text } => {
            tx.execute("INSERT INTO ui_object_metadata(object_sha256,bytes,text_kind,validated_at) VALUES(?1,?2,?3,?4) ON CONFLICT(object_sha256) DO UPDATE SET bytes=excluded.bytes,text_kind=excluded.text_kind,validated_at=excluded.validated_at", params![sha,bytes as i64,if text {"text"}else{"binary"},crate::time::rfc3339_millis_utc(ctx.now())]).map_err(sqlite_error)?;
        }
        #[cfg(debug_assertions)]
        Request::Register(rows) => super::runner::register(&tx, &rows)?,
    }
    writer::commit(tx, ctx)
}

pub use gc::{GcReport, ObjectScan};
impl Store {
    /// Collection from an already-owned blocking worker. Mark directly on that worker: enqueueing another
    /// blocking job here would deadlock a one-thread blocking pool while its owner waits for the nested job.
    /// The runtime is used only to await the independent database writer and its bounded sweep batches.
    pub fn collect_objects_blocking(
        &self,
        project: &std::path::Path,
        grace: std::time::Duration,
        runtime: &tokio::runtime::Handle,
    ) -> Result<GcReport, PersistError> {
        let now = self
            .options
            .clock
            .as_ref()
            .map_or_else(std::time::SystemTime::now, |c| c.0.now());
        let marked = gc::mark(
            self.reader()?,
            project,
            grace,
            now,
            self.options.faults.as_ref(),
        )?;
        runtime.block_on(async {
            let scan = self
                .writer
                .object_gc_scan(project.to_owned(), grace, marked)
                .await?;
            self.object_gc_sweep(scan).await
        })
    }

    pub async fn object_gc_scan(
        &self,
        project: &std::path::Path,
        grace: std::time::Duration,
    ) -> Result<ObjectScan, PersistError> {
        let reader = self.reader()?;
        let root = project.to_owned();
        // The immutable history is marked on a read snapshot off the writer. The writer rechecks the new tail and
        // all mutable authority roots in its tombstone transaction, so controls are not held by a history scan.
        let now = self
            .options
            .clock
            .as_ref()
            .map_or_else(std::time::SystemTime::now, |c| c.0.now());
        let hooks = self.options.faults.clone();
        let marked = tokio::task::spawn_blocking(move || {
            gc::mark(reader, &root, grace, now, hooks.as_ref())
        })
        .await
        .map_err(|e| PersistError::Storage(format!("object root scan: {e}")))??;
        self.writer
            .object_gc_scan(project.to_owned(), grace, marked)
            .await
    }
    pub async fn object_gc_sweep(&self, mut scan: ObjectScan) -> Result<GcReport, PersistError> {
        let mut total = GcReport::default();
        loop {
            // Move the closure through the writer jobs: never clone all roots for each bounded batch.
            let (remaining, report) = self.writer.object_gc_sweep(scan).await?;
            scan = remaining;
            total.collected.extend(report.collected);
            total.removed_staged.extend(report.removed_staged);
            total.diagnostics.extend(report.diagnostics);
            if scan.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok(total)
    }
    pub async fn collect_objects(
        &self,
        project: &std::path::Path,
        grace: std::time::Duration,
    ) -> Result<GcReport, PersistError> {
        self.object_gc_sweep(self.object_gc_scan(project, grace).await?)
            .await
    }
}
pub(super) use gc::{Mark, scan, sweep};

#[cfg(debug_assertions)]
impl Store {
    pub async fn debug_seed_object_roots(&self) -> Result<Vec<(String, String)>, PersistError> {
        self.writer.object_roots_fixture().await
    }
}
#[cfg(debug_assertions)]
impl Reader {
    pub fn debug_object_references(&self) -> Result<Vec<(String, String, String)>, PersistError> {
        self.conn.prepare("SELECT owner_kind,owner_id,object_sha256 FROM ui_object_references ORDER BY owner_kind,owner_id,object_sha256").map_err(sqlite_error)?.query_map([],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(sqlite_error)?.collect::<Result<_,_>>().map_err(sqlite_error)
    }
    pub fn debug_history_counts(&self) -> Result<[i64; 3], PersistError> {
        self.conn.query_row("SELECT (SELECT count(*) FROM events),(SELECT count(*) FROM evidence),(SELECT count(*) FROM acceptance_results)",[],|r|Ok([r.get(0)?,r.get(1)?,r.get(2)?])).map_err(sqlite_error)
    }
}
