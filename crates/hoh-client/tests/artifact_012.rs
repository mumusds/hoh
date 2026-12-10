//! TEST-012-02 (AC-012-02, REQ-012): Range assembly, search cursors and the binary PTY view.
//!
//! This is an integration test because `contracts/acceptance-scenarios.json` binds TEST-012-02 to
//! `check_id=integration`, and `scripts/product/cargo-tests.sh integration` runs only `--test '*'`
//! targets. Host registration uses `debug_register_artifacts`, which exists only with debug
//! assertions, so the whole target is debug-only: release clippy (`--all-targets --release`) still
//! type-checks an empty crate and does not name that hook.
//!
//! Self-test against the host's OpenAPI routes. Not acceptance.
#![cfg(debug_assertions)]
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_client::HostInfo;
use hoh_client::artifact::{
    ArtifactMatch, ArtifactPageReader, ArtifactSearchPage, BinaryDownload, BodySegment,
    assemble_ranges, binary_download_view, get_range, search_all, search_page,
};
use hoh_client::block_action::MAX_PAGE_BYTES;
use hoh_client::block_cache::{PageReader, PageRequest, ReaderErrorKind};
use std::io::{Read as _, Write as _};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MARKER: &[u8] = b"\x1b]9999;HOH_M4T05_B_MARKER\x07";
const EIGHT_MIB: usize = 8 * 1024 * 1024;
const TOTAL: usize = 20 * 1024 * 1024 + 17;
const CJK: &str = "中文X";
const EMPTY_QUERY: &str = "NO_SUCH_M4T05_NEEDLE";
const PROBE_ENV: &str = "HOH_CLIENT_ARTIFACT_PROBE";

fn assert_same_bytes(got: &[u8], want: &[u8], what: &str) {
    if got == want {
        return;
    }
    let at = got
        .iter()
        .zip(want.iter())
        .position(|(a, b)| a != b)
        .unwrap_or(got.len().min(want.len()));
    panic!(
        "{what}: got {} bytes, want {} bytes, first difference at {at}",
        got.len(),
        want.len()
    );
}

/// LF (0x0A) is the only C0 byte [`binary_download_view`] emits: one line break per metadata
/// field. Raw PTY mode does not translate LF, so BEL, NUL, DEL, ESC and C1 in the capture are leaks.
fn assert_no_leaked_controls(captured: &[u8]) {
    for (index, byte) in captured.iter().copied().enumerate() {
        let c0 = byte <= 0x1F && byte != b'\n';
        let del = byte == 0x7F;
        let c1 = (0x80..=0x9F).contains(&byte);
        assert!(
            !c0 && !del && !c1,
            "captured byte {byte:#04x} at {index} is a C0 (other than LF), DEL or C1 control"
        );
    }
}

fn poll_page(
    reader: &mut ArtifactPageReader,
    id: u64,
) -> Result<Vec<u8>, hoh_client::block_cache::ReaderError> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(answer) = reader.poll(id) {
            return answer;
        }
        assert!(Instant::now() < end, "page {id} did not answer");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn occurrences(hay: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return Vec::new();
    }
    hay.windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(index, _)| index)
        .collect()
}

fn text_fixture() -> (Vec<u8>, usize, usize, usize) {
    let mut buf = vec![b'z'; TOTAL];
    buf[..3].copy_from_slice(b"aaa");
    let cjk = CJK.as_bytes();
    let at_page = MAX_PAGE_BYTES - 3;
    let at_eight = EIGHT_MIB - 3;
    let at_end = TOTAL - cjk.len();
    buf[at_page..at_page + cjk.len()].copy_from_slice(cjk);
    buf[at_eight..at_eight + cjk.len()].copy_from_slice(cjk);
    buf[at_end..].copy_from_slice(cjk);
    (buf, at_page, at_eight, at_end)
}

fn binary_fixture() -> Vec<u8> {
    let mut body = b"prefix".to_vec();
    body.push(0);
    body.push(0xFF);
    body.extend_from_slice(MARKER);
    body.extend_from_slice(&[0x80, 0xBF]);
    body.extend_from_slice(b"suffix");
    body
}

fn capture_pty(payload: &[u8]) -> R<Vec<u8>> {
    use rustix::fs::{Mode, OFlags};
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let slave = rustix::fs::open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut termios = tcgetattr(&slave)?;
    termios.make_raw();
    tcsetattr(&slave, OptionalActions::Now, &termios)?;
    let mut slave = std::fs::File::from(slave);
    slave.write_all(payload)?;
    slave.flush()?;
    drop(slave);
    let mut master = std::fs::File::from(master);
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match master.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    Ok(out)
}

fn runtime() -> R<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?)
}

/// WAL probe of the hosts this binary starts. Ignored unless this process is that probe.
#[test]
#[ignore = "helper process of the WAL self-test of the hosts these tests start"]
fn probe_helper() {
    if std::env::var_os(PROBE_ENV).is_some() {
        std::process::exit(hoh_core::persistence::selftest::probe_main());
    }
}

async fn start_when_free(
    config: hoh_app::host::HostConfig,
) -> Result<hoh_app::host::Host, hoh_app::host::StartError> {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match hoh_app::host::Host::start(config.clone()).await {
            Err(err) if err.exit_code == 69 && std::time::Instant::now() < end => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

fn host_config(project: &std::path::Path) -> R<hoh_app::host::HostConfig> {
    let mut config = hoh_app::host::HostConfig::new(project);
    config.port = 0;
    config.store.wal_probe = Some(hoh_core::persistence::selftest::ProbeCommand {
        program: std::env::current_exe()?,
        args: [
            "probe_helper",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(std::ffi::OsString::from)
        .to_vec(),
        env: vec![(PROBE_ENV.into(), "1".into())],
        answer_timeout: Duration::from_secs(10),
    });
    Ok(config)
}

struct Running {
    dir: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    host: hoh_app::host::Host,
}

impl Running {
    fn start() -> R<Self> {
        let dir = tempfile::Builder::new().prefix("m4t05-s3fix1-").tempdir()?;
        let runtime = runtime()?;
        let host = runtime.block_on(start_when_free(host_config(dir.path())?))?;
        Ok(Self { dir, runtime, host })
    }

    fn info(&self) -> HostInfo {
        HostInfo {
            pid: std::process::id(),
            socket: self.host.socket.clone(),
            token: self.host.token.clone(),
        }
    }

    fn register(&self, bytes: &[u8]) -> R<(String, String)> {
        let project = self.dir.path();
        let sha = hoh_core::objects::put(project, bytes).map_err(std::io::Error::other)?;
        let path = hoh_core::objects::relative_path(&sha);
        let id = format!("{sha}:{path}");
        self.runtime
            .block_on(self.host.store().debug_register_artifacts(vec![
                hoh_core::persistence::ArtifactRow {
                    text_kind: sha.clone().text_classification().map(Into::into),
                    sha256: sha.clone(),
                    path,
                    bytes: bytes.len() as u64,
                    mime: "application/octet-stream".into(),
                    kind: "fixture".into(),
                    name: "object".into(),
                },
            ]))?;
        Ok((id, sha.to_string()))
    }

    fn shutdown(self) {
        assert!(self.runtime.block_on(self.host.shutdown()));
    }
}

fn assert_context(matches: &[ArtifactMatch], query: &str) {
    for item in matches {
        assert!(
            item.context.len() <= 256,
            "context is {} bytes",
            item.context.len()
        );
        assert!(item.context.is_char_boundary(item.context.len()));
        assert!(
            item.context.contains(query),
            "context {:?} does not contain {query}",
            item.context
        );
        assert_eq!(item.length, query.len() as u64);
    }
}

fn walk(
    host: &HostInfo,
    artifact_id: &str,
    query: &str,
) -> R<(Vec<ArtifactMatch>, usize, ArtifactSearchPage)> {
    let mut cursor = None;
    let mut all = Vec::new();
    let mut pages = 0usize;
    let mut first_continue = None;
    loop {
        pages += 1;
        assert!(pages < 20, "search did not end");
        let page = search_page(host, artifact_id, query, 1, cursor.as_deref())?;
        if pages == 1 && first_continue.is_none() {
            first_continue = Some(page.clone());
        }
        all.extend(page.items.iter().cloned());
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => {
                let first = first_continue.ok_or("a first page")?;
                return Ok((all, pages, first));
            }
        }
    }
}

#[test]
fn test_012_02_range_assembly_search_cursor_and_binary_pty() -> R {
    let (text, at_page, at_eight, at_end) = text_fixture();
    let cjk = CJK.as_bytes();
    assert_eq!(occurrences(&text, cjk), vec![at_page, at_eight, at_end]);
    assert_eq!(occurrences(&text, b"aa"), vec![0, 1]);
    assert!(at_page < MAX_PAGE_BYTES && at_page + cjk.len() > MAX_PAGE_BYTES);
    assert!(at_eight < EIGHT_MIB && at_eight + cjk.len() > EIGHT_MIB);
    assert_eq!(&text[at_end..], cjk);
    assert_eq!(text.len(), TOTAL);

    let binary = binary_fixture();
    assert!(binary.contains(&0));
    assert!(binary.contains(&0xFF));
    assert_eq!(occurrences(&binary, MARKER).len(), 1);

    let running = Running::start()?;
    let host = running.info();
    let (text_id, text_sha) = running.register(&text)?;
    let (binary_id, binary_sha) = running.register(&binary)?;

    let assembled = assemble_ranges(
        &host,
        &text_id,
        &text_sha,
        text.len() as u64,
        MAX_PAGE_BYTES,
    )?;
    assert_same_bytes(
        &assembled,
        &text,
        "range assembly dropped or duplicated bytes",
    );
    assert_eq!(&assembled[at_page..at_page + cjk.len()], cjk);
    assert_eq!(&assembled[at_eight..at_eight + cjk.len()], cjk);
    assert_eq!(&assembled[at_end..], cjk);

    let (cjk_hits, _, first) = walk(&host, &text_id, CJK)?;
    assert_eq!(
        cjk_hits
            .iter()
            .map(|item| item.byte_offset as usize)
            .collect::<Vec<_>>(),
        vec![at_page, at_eight, at_end]
    );
    assert_context(&cjk_hits, CJK);
    let cursor = first
        .next_cursor
        .clone()
        .ok_or("the first search page must continue")?;
    let replay = search_page(&host, &text_id, CJK, 1, Some(&cursor))?;
    let replay_again = search_page(&host, &text_id, CJK, 1, Some(&cursor))?;
    assert_eq!(
        replay, replay_again,
        "the same cursor must return the same page"
    );
    assert_eq!(replay.items.len(), 1, "replayed cursor page: {replay:?}");
    assert_eq!(
        replay.items[0].byte_offset, at_eight as u64,
        "replayed cursor must be the second CJK match: {replay:?}"
    );
    let via_helper = search_all(&host, &text_id, CJK, 1)?;
    assert_eq!(via_helper, cjk_hits);

    let (aa_hits, _, _) = walk(&host, &text_id, "aa")?;
    assert_eq!(
        aa_hits
            .iter()
            .map(|item| item.byte_offset)
            .collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_context(&aa_hits, "aa");

    let (empty_hits, empty_pages, empty_first) = walk(&host, &text_id, EMPTY_QUERY)?;
    assert!(empty_hits.is_empty());
    assert!(
        empty_pages >= 2,
        "an empty match still walks windows until next_cursor is null, pages={empty_pages}"
    );
    assert!(empty_first.items.is_empty());
    assert!(empty_first.next_cursor.is_some());
    assert!(search_all(&host, &text_id, EMPTY_QUERY, 1)?.is_empty());

    let refused = search_all(&host, &binary_id, "prefix", 1).expect_err("binary search");
    assert_eq!(refused.status, Some(422), "{refused:?}");
    assert_eq!(refused.code, "ARTIFACT_NOT_TEXT");
    assert_eq!(refused.kind, ReaderErrorKind::NotText);

    let marker_at = occurrences(&binary, MARKER)[0];
    let got = get_range(
        &host,
        &binary_id,
        &binary_sha,
        marker_at as u64,
        (marker_at + MARKER.len() - 1) as u64,
    )?;
    assert_eq!(
        got, MARKER,
        "Range GET of a binary object returns the bytes and is not 422"
    );

    let mut reader = ArtifactPageReader::new(host.clone());
    reader.bind(
        "binary",
        1,
        vec![BodySegment {
            artifact_id: binary_id.clone(),
            sha256: binary_sha.clone(),
            first_offset: 0,
            len: binary.len() as u64,
            text: false,
        }],
    );
    reader.start(&PageRequest {
        id: 3,
        block_id: "binary".to_owned(),
        seq: 1,
        offset: 0,
        len: binary.len(),
    });
    match poll_page(&mut reader, 3) {
        Err(err) => assert_eq!(err.kind, ReaderErrorKind::NotText, "{err:?}"),
        Ok(bytes) => panic!("ArtifactPageReader returned binary bytes: {bytes:?}"),
    }

    let view = binary_download_view(&BinaryDownload {
        artifact_id: format!("{binary_id}\0{}", String::from_utf8_lossy(MARKER)),
        sha256: format!("{binary_sha}\x7f"),
        bytes: binary.len() as u64,
        media_type: "application/octet-stream\u{009b}".to_owned(),
    });
    assert!(view.contains("action download"));
    assert!(view.contains(&format!("bytes {}\n", binary.len())));
    assert!(!view.contains('\u{1b}'));
    let captured = capture_pty(view.as_bytes())?;
    assert_eq!(occurrences(&captured, MARKER).len(), 0);
    assert_no_leaked_controls(&captured);
    let text = String::from_utf8_lossy(&captured);
    assert!(
        text.contains(&format!("artifact {binary_id}")),
        "id missing: {text}"
    );
    assert!(
        text.contains(&format!("sha256 {binary_sha}\n")),
        "sha256 missing: {text}"
    );
    assert!(
        text.contains(&format!("bytes {}\n", binary.len())),
        "size missing: {text}"
    );
    assert!(
        text.contains("media application/octet-stream\n"),
        "media type missing: {text}"
    );
    assert!(
        text.contains("action download\n"),
        "download action missing: {text}"
    );

    running.shutdown();
    Ok(())
}
