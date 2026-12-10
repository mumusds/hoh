//! Registered artifact reads, pinned from the final tombstone check through stream completion.
use super::http::{self, Shared};
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use hoh_core::objects::pins::{Pin, Pins};
use hoh_core::persistence::ArtifactInfo;
use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Identity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_ns: i64,
    ctime: i64,
    ctime_ns: i64,
}
impl From<&Metadata> for Identity {
    fn from(m: &Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            mtime: m.mtime(),
            mtime_ns: m.mtime_nsec(),
            ctime: m.ctime(),
            ctime_ns: m.ctime_nsec(),
        }
    }
}
#[derive(Debug, Clone)]
struct Validated {
    sha: String,
    text: bool,
}
#[derive(Debug, Default)]
pub(super) struct Cache(Mutex<HashMap<Identity, Validated>>);

#[derive(Debug)]
enum Failure {
    Missing(&'static str),
    Invalid,
    Io(io::Error),
    NotText,
}
impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::NotFound {
            Self::Missing("missing_file")
        } else {
            Self::Io(e)
        }
    }
}
fn failure(e: Failure, id: &str) -> Response {
    let (status, code, reason) = match e {
        Failure::Missing(reason) => (StatusCode::NOT_FOUND, "ARTIFACT_NOT_FOUND", reason),
        Failure::Invalid => (StatusCode::CONFLICT, "ARTIFACT_INVALID", "size_or_hash"),
        Failure::NotText => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "ARTIFACT_NOT_TEXT",
            "binary",
        ),
        Failure::Io(e) => {
            let reason = if e.kind() == io::ErrorKind::PermissionDenied {
                "permission"
            } else {
                "io"
            };
            eprintln!("hoh host: artifact read: {e}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "ARTIFACT_UNREADABLE",
                reason,
            )
        }
    };
    (status, axum::Json(serde_json::json!({"code":code,"message":code,"retryable":false,"current_revision":null,"details":{"reason":reason,"artifact_id":id}}))).into_response()
}

/// Never follow a registered path outside the project, including through an intermediate symlink.
fn open(root: &std::path::Path, path: &str) -> Result<File, Failure> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::path::Component;
    let components = std::path::Path::new(path).components().collect::<Vec<_>>();
    if components.is_empty()
        || components
            .iter()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(Failure::Invalid);
    }
    let mut dir = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    for (i, c) in components.iter().enumerate() {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let flags = if i + 1 == components.len() {
            flags
        } else {
            flags | OFlags::DIRECTORY
        };
        dir = openat(&dir, c.as_os_str(), flags, Mode::empty()).map_err(io::Error::from)?;
    }
    let file = File::from(dir);
    if !file.metadata()?.is_file() {
        return Err(Failure::Invalid);
    }
    Ok(file)
}

impl Cache {
    fn validate(
        &self,
        file: &mut File,
        info: &ArtifactInfo,
        require_text: bool,
    ) -> Result<bool, Failure> {
        let before = Identity::from(&file.metadata()?);
        if before.size != info.bytes {
            return Err(Failure::Invalid);
        }
        let cached = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&before)
            .cloned();
        let valid = match cached {
            Some(v) => v,
            None => {
                let (sha, size, text) = hoh_core::objects::inspect::inspect(file)?;
                if size != info.bytes || Identity::from(&file.metadata()?) != before {
                    return Err(Failure::Invalid);
                }
                let v = Validated { sha, text };
                let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
                // Identity caching is bounded independently of object history; eviction only costs revalidation.
                if cache.len() >= 1024 {
                    cache.clear();
                }
                cache.insert(before, v.clone());
                v
            }
        };
        if valid.sha != info.sha256 {
            return Err(Failure::Invalid);
        }
        if require_text && !valid.text {
            return Err(Failure::NotText);
        }
        Ok(valid.text)
    }
}

fn range(value: &str, size: u64) -> Option<(u64, u64)> {
    // RFC 9110 §14.1.2: the range unit is a case-insensitive token (`Bytes=`, `BYTES=`); the byte-range set
    // after the separator keeps its exact syntax, so no other Range answer changes (M4T03S4-205).
    let (unit, v) = value.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = v.split_once('-')?;
    let number = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            None
        } else {
            s.parse().ok()
        }
    };
    if size == 0 {
        return None;
    }
    if start.is_empty() {
        let count = number(end)?;
        if count == 0 {
            return None;
        }
        return Some((size.saturating_sub(count), size - 1));
    }
    let start = number(start)?;
    let end = if end.is_empty() {
        size - 1
    } else {
        number(end)?.min(size - 1)
    };
    (start < size && start <= end).then_some((start, end))
}

pub(super) async fn get(
    State(shared): State<Arc<Shared>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let lookup = id.clone();
    let info = match http::read(&shared, move |r| r.artifact(&lookup)).await {
        Ok(Some(info)) => info,
        Ok(None) => return failure(Failure::Missing("unknown_id"), &id),
        Err(e) => return http::store_error(&shared, "", e).await,
    };
    if hoh_core::objects::object_path(&shared.root, &info.sha256).is_err() {
        return failure(Failure::Invalid, &id);
    }
    let root = shared.root.clone();
    let sha = info.sha256.clone();
    let pin = match super::begun::spawn_blocking(move || {
        Pins::for_project(&root).map(|pins| pins.pin(&sha))
    })
    .await
    {
        Ok(Ok(pin)) => pin,
        Ok(Err(e)) => return failure(e.into(), &id),
        Err(e) => return failure(Failure::Io(io::Error::other(e)), &id),
    };
    // Acquiring a pin may wait behind GC. Re-read tombstone after it, never trust the first lookup.
    let lookup = id.clone();
    match http::read(&shared, move |r| r.artifact(&lookup)).await {
        Ok(Some(now)) if now.collected => return failure(Failure::Missing("collected"), &id),
        Ok(Some(_)) => {}
        Ok(None) => return failure(Failure::Missing("unknown_id"), &id),
        Err(e) => return http::store_error(&shared, "", e).await,
    }
    let owner = shared.clone();
    let work_info = info.clone();
    let prepared = super::begun::spawn_blocking(move || {
        let mut file = open(&owner.root, &work_info.path)?;
        let text = owner
            .artifact_cache
            .validate(&mut file, &work_info, false)?;
        Ok::<_, Failure>((file, pin, text))
    })
    .await;
    let (mut file, pin, text) = match prepared {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => return failure(e, &id),
        Err(e) => return failure(Failure::Io(io::Error::other(e)), &id),
    };
    if info.text_kind.as_deref() != Some(if text { "text" } else { "binary" })
        && let Err(e) = shared
            .store
            .record_object_metadata(info.sha256.clone(), info.bytes, text)
            .await
    {
        // These bytes already passed size/hash validation. Derived text metadata must not make
        // reads of committed objects depend on writer availability (CR-028 §5).
        eprintln!(
            "hoh host: artifact classification write failed for {}: {e}",
            info.sha256
        );
    }
    let ranges = headers.get_all(header::RANGE).iter().collect::<Vec<_>>();
    let selected = if ranges.is_empty() {
        None
    } else {
        let selected = (ranges.len() == 1)
            .then(|| ranges[0].to_str().ok().and_then(|s| range(s, info.bytes)))
            .flatten();
        match selected {
            Some(r) => Some(r),
            None => {
                let mut response=(StatusCode::RANGE_NOT_SATISFIABLE,axum::Json(serde_json::json!({"code":"ARTIFACT_RANGE_INVALID","message":"one satisfiable byte range is required","retryable":false,"current_revision":null}))).into_response();
                if let Err(e) = set_header(
                    &mut response,
                    header::CONTENT_RANGE,
                    format!("bytes */{}", info.bytes),
                ) {
                    return failure(e, &id);
                }
                return response;
            }
        }
    };
    let (offset, bytes) = selected
        .map(|(a, b)| (a, b - a + 1))
        .unwrap_or((0, info.bytes));
    if let Err(e) = file.seek(SeekFrom::Start(offset)) {
        return failure(e.into(), &id);
    }
    let stream = futures_util::stream::unfold(Some((file, bytes, pin)), |state| async move {
        let (mut file, left, pin): (File, u64, Pin) = state?;
        if left == 0 {
            return None;
        }
        let read = super::begun::spawn_blocking(move || {
            let mut buffer = vec![0u8; left.min(65536) as usize];
            match file.read(&mut buffer) {
                Ok(0) => Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "artifact changed during streaming",
                )),
                Ok(n) => {
                    buffer.truncate(n);
                    Ok((buffer, file, left - n as u64, pin))
                }
                Err(e) => Err(e),
            }
        })
        .await;
        match read {
            Ok(Ok((bytes, file, left, pin))) => {
                Some((Ok::<_, io::Error>(bytes), Some((file, left, pin))))
            }
            Ok(Err(e)) => Some((Err(e), None)),
            Err(e) => Some((Err(io::Error::other(e)), None)),
        }
    });
    let mut response = Body::from_stream(stream).into_response();
    *response.status_mut() = if selected.is_some() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/octet-stream"),
    );
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, bytes.into());
    response.headers_mut().insert(
        header::ACCEPT_RANGES,
        axum::http::HeaderValue::from_static("bytes"),
    );
    if let Err(e) = set_header(&mut response, header::ETAG, format!("\"{}\"", info.sha256)) {
        return failure(e, &id);
    }
    if let Some((a, b)) = selected
        && let Err(e) = set_header(
            &mut response,
            header::CONTENT_RANGE,
            format!("bytes {a}-{b}/{}", info.bytes),
        )
    {
        return failure(e, &id);
    }
    response
}
fn set_header(
    response: &mut Response,
    name: axum::http::HeaderName,
    value: String,
) -> Result<(), Failure> {
    response
        .headers_mut()
        .insert(name, value.parse().map_err(|_| Failure::Invalid)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_required_and_expected_digest_are_checked_even_after_cache_hit()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("binary");
        std::fs::write(&path, b"prefix\0suffix")?;
        let info = ArtifactInfo {
            sha256: hoh_core::objects::inspect::inspect(&mut b"prefix\0suffix".as_slice())?.0,
            path: "binary".into(),
            bytes: 13,
            mime: "application/octet-stream".into(),
            collected: false,
            text_kind: None,
        };
        let cache = Cache::default();
        let mut file = File::open(&path)?;
        assert!(matches!(cache.validate(&mut file, &info, false), Ok(false)));
        assert!(matches!(
            cache.validate(&mut file, &info, true),
            Err(Failure::NotText)
        ));
        assert_eq!(
            failure(Failure::NotText, "binary").status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        let wrong = ArtifactInfo {
            sha256: "a".repeat(64),
            ..info
        };
        assert!(matches!(
            cache.validate(&mut file, &wrong, false),
            Err(Failure::Invalid)
        ));
        Ok(())
    }
    #[test]
    fn single_range_boundaries_and_overflow() {
        assert_eq!(range("bytes=0-0", 1), Some((0, 0)));
        assert_eq!(range("bytes=-20", 3), Some((0, 2)));
        assert_eq!(range("bytes=2-", 3), Some((2, 2)));
        for invalid in [
            "bytes=-0",
            "bytes=3-4",
            "bytes=1-0",
            "bytes=0-1,2-3",
            "bytes=+0-1",
            "bytes=18446744073709551616-",
            "items=0-1",
        ] {
            assert_eq!(range(invalid, 3), None, "{invalid}");
        }
        assert_eq!(range("bytes=0-", 0), None);
    }
}
