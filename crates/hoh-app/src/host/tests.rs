//! The project lock (`DirLock`).

use super::DirLock;

/// A lock released while a copy of its descriptor lives on (a child another thread forked and has not yet exec'd
/// holds one) is free: the lock belongs to the open file description, so closing one descriptor alone would leave it
/// held until the copy is closed (the doctor tests' "a host holds" flake, M2-T15 S6b).
#[test]
fn a_released_project_lock_is_free_while_a_copy_of_its_descriptor_lives() {
    let dir = tempfile::tempdir().expect("temp dir");
    let held = DirLock::try_take(dir.path())
        .expect("open")
        .expect("the lock is free");
    let copy = held.0.try_clone().expect("a copy of the descriptor");
    assert!(
        DirLock::try_take(dir.path()).expect("open").is_none(),
        "held while the lock lives"
    );
    drop(held);
    assert!(
        DirLock::try_take(dir.path()).expect("open").is_some(),
        "free once released, the copy still open"
    );
    drop(copy);
}

#[test]
fn a_bound_socket_is_private_before_the_host_can_publish_it() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("host.sock");
    let _bound = super::bind_socket(&socket)?;
    assert_eq!(std::fs::metadata(&socket)?.permissions().mode() & 0o077, 0);
    Ok(())
}

#[test]
fn the_host_socket_keeps_the_platform_default_backlog() -> std::io::Result<()> {
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    // Keep the connections pending: no accept thread and no scheduling-dependent burst against a running host.
    fn pending(path: &std::path::Path) -> std::io::Result<Vec<std::os::fd::OwnedFd>> {
        let address = SocketAddrUnix::new(path)?;
        let mut clients = Vec::new();
        for _ in 0..256 {
            let fd = rustix::net::socket_with(
                AddressFamily::UNIX,
                SocketType::STREAM,
                SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
                None,
            )?;
            match rustix::net::connect(&fd, &address) {
                Ok(()) => clients.push(fd),
                Err(rustix::io::Errno::AGAIN) => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(clients)
    }
    let dir = tempfile::tempdir()?;
    let default_path = dir.path().join("default.sock");
    let _default = std::os::unix::net::UnixListener::bind(&default_path)?;
    let expected = pending(&default_path)?;
    let host_path = dir.path().join("host.sock");
    let host = super::bind_socket(&host_path)?;
    super::listen_socket(&host)?;
    let actual = pending(&host_path)?;
    assert_eq!(
        actual.len(),
        expected.len(),
        "pending connections before accept"
    );
    Ok(())
}

/// S2D-RCA-010: `.hoh/host.sock` has to fit `sockaddr_un` (107 bytes), which leaves a project path about 92. A start
/// refused for it names the path's length beside the limit, so the user sees by how much to shorten it.
#[test]
fn s2d_rca_010_a_socket_path_too_long_names_its_length_and_the_limit()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("p".repeat(100));
    std::fs::create_dir_all(&project)?;
    let length = project.join(".hoh").join("host.sock").as_os_str().len();
    assert!(length > super::SOCKET_PATH_MAX, "premise: {length} bytes");
    let mut config = super::HostConfig::new(&project);
    // The store's WAL self-test runs before the socket is checked; its second process is this test binary.
    config.store.wal_probe = Some(wal_probe()?);
    let runtime = tokio::runtime::Runtime::new()?;
    let message = match runtime.block_on(super::Host::start(config)) {
        Ok(host) => {
            runtime.block_on(host.shutdown());
            return Err("a host started whose socket path does not fit".into());
        }
        Err(e) => e.to_string(),
    };
    assert!(
        message.contains("the socket path"),
        "premise: the start was not refused for its socket path: {message}"
    );
    assert!(
        message.contains(&format!("is {length} bytes")),
        "the path's length {length} is not named: {message}"
    );
    assert!(
        message.contains("longer than 107 bytes"),
        "the limit is not named: {message}"
    );
    Ok(())
}

/// The WAL self-test's second process for a host a unit test starts: this test binary running [`wal_probe_helper`]
/// (as `verify::freeze::tests` does for its store).
fn wal_probe() -> std::io::Result<hoh_core::persistence::selftest::ProbeCommand> {
    Ok(hoh_core::persistence::selftest::ProbeCommand {
        program: std::env::current_exe()?,
        args: [
            "host::tests::wal_probe_helper",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(Into::into)
        .to_vec(),
        env: vec![],
        answer_timeout: std::time::Duration::from_secs(10),
    })
}

#[test]
#[ignore = "invoked by the host WAL probe in s2d_rca_010_a_socket_path_too_long_names_its_length_and_the_limit"]
fn wal_probe_helper() {
    std::process::exit(hoh_core::persistence::selftest::probe_main());
}
