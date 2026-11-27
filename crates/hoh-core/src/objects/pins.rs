//! Process-local pins shared by object producers, readers and the sole persistence writer.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

type Counts = HashMap<String, usize>;
type Registry = HashMap<PathBuf, Weak<Mutex<Counts>>>;
static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

#[derive(Clone, Debug)]
pub struct Pins(Arc<Mutex<Counts>>);

impl Pins {
    pub fn for_project(project: &Path) -> std::io::Result<Self> {
        let project = project.canonicalize()?;
        let mut registry = REGISTRY
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        registry.retain(|_, v| v.strong_count() > 0);
        let table = registry
            .get(&project)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let table = Arc::new(Mutex::new(HashMap::new()));
                registry.insert(project, Arc::downgrade(&table));
                table
            });
        Ok(Self(table))
    }
    pub fn pin(&self, sha: &str) -> Pin {
        *self.lock().entry(sha.to_owned()).or_default() += 1;
        Pin(Arc::new(Lease {
            pins: self.clone(),
            sha: sha.to_owned(),
        }))
    }
    pub fn count(&self, sha: &str) -> usize {
        self.lock().get(sha).copied().unwrap_or_default()
    }
    pub(crate) fn lock(&self) -> MutexGuard<'_, Counts> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Clones keep the same lease alive; cancellation, errors and completed transactions drop it normally.
#[derive(Clone, Debug)]
pub struct Pin(Arc<Lease>);

impl Pin {
    pub fn sha256(&self) -> &str {
        &self.0.sha
    }
}

#[derive(Debug)]
struct Lease {
    pins: Pins,
    sha: String,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut pins = self.pins.lock();
        if let Some(n) = pins.get_mut(&self.sha) {
            *n -= 1;
            if *n == 0 {
                pins.remove(&self.sha);
            }
        }
    }
}

/// A verified publication digest, carrying its reservation through registration and commit.
/// Deserialized digests are historical facts and do not create a reservation.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct ObjectHash {
    sha: String,
    #[serde(skip)]
    reservation: Option<Pin>,
    #[serde(skip)]
    text: Option<bool>,
    #[serde(skip)]
    canonical: bool,
}
impl ObjectHash {
    pub fn as_str(&self) -> &str {
        &self.sha
    }
    pub(super) fn reserved(sha: String, reservation: Pin, text: bool) -> Self {
        Self {
            sha,
            reservation: Some(reservation),
            text: Some(text),
            canonical: true,
        }
    }
    pub(super) fn in_place(sha: String, reservation: Pin, text: bool) -> Self {
        Self {
            sha,
            reservation: Some(reservation),
            text: Some(text),
            canonical: false,
        }
    }
    pub fn text_classification(&self) -> Option<bool> {
        self.text
    }
    pub fn reservation(&self) -> Option<&Pin> {
        self.reservation.as_ref()
    }
    /// Only a successful canonical put proves that the path covered by a GC tombstone exists again.
    pub fn published_canonical(&self) -> bool {
        self.canonical && self.reservation.is_some()
    }
}
impl std::ops::Deref for ObjectHash {
    type Target = str;
    fn deref(&self) -> &str {
        &self.sha
    }
}
impl std::fmt::Display for ObjectHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.sha.fmt(f)
    }
}
impl From<String> for ObjectHash {
    fn from(sha: String) -> Self {
        Self {
            sha,
            reservation: None,
            text: None,
            canonical: false,
        }
    }
}
impl From<&str> for ObjectHash {
    fn from(sha: &str) -> Self {
        sha.to_owned().into()
    }
}
impl AsRef<std::ffi::OsStr> for ObjectHash {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.sha.as_ref()
    }
}
impl PartialEq for ObjectHash {
    fn eq(&self, other: &Self) -> bool {
        self.sha == other.sha
    }
}
impl Eq for ObjectHash {}
impl PartialEq<String> for ObjectHash {
    fn eq(&self, other: &String) -> bool {
        &self.sha == other
    }
}
impl PartialEq<ObjectHash> for String {
    fn eq(&self, other: &ObjectHash) -> bool {
        self == &other.sha
    }
}
impl PartialEq<str> for ObjectHash {
    fn eq(&self, other: &str) -> bool {
        self.sha == other
    }
}
impl PartialEq<&str> for ObjectHash {
    fn eq(&self, other: &&str) -> bool {
        self.sha == *other
    }
}

impl AsRef<Path> for ObjectHash {
    fn as_ref(&self) -> &Path {
        Path::new(&self.sha)
    }
}
