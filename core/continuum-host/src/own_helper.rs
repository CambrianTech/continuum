//! A helper process its owner starts and that connects back to it (card 4f5d3eb3): the LiveKit bridge.
//!
//! The owner listens where nobody else was told to look, launches the helper with that address and a one-time secret in
//! its environment, and takes the one connection that presents the secret. So the connection arriving is the helper being
//! ready, nothing is probed and no well-known port or socket is held; the helper's exit before it is the failure; and a
//! helper whose owner is gone finds nobody to connect to, or the end of its stream, and ends. Before this the helper
//! listened and the owner dialled it on its first call: one started by a core that made no call waited for a
//! connection across two later builds (the 5090, 2026-12-26).
//!
//! [`crate::owned_launch`] never writes a launch's environment anywhere, so the secret is in no argument and no log.

use std::io;
use std::path::Path;
use std::pin::Pin;
use std::process::{Command, ExitStatus};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::owned_launch::{launch, Outputs};

/// What an owner and its helper speak over.
pub use os::Stream;

/// Where the owner listens, and what the helper presents there: the two things only the launch carries.
const OWNER: &str = "CONTINUUM_HELPER_OWNER";
const SECRET: &str = "CONTINUUM_HELPER_SECRET";

/// What a helper presents to its owner. Made anew for each launch from a source nobody can guess.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Secret(pub [[u8; 16]; 2]);

impl Secret {
    fn words(self) -> String {
        self.0.iter().flatten().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// A helper that has connected.
pub struct Helper {
    pub stream: Stream,
    /// Its exit. Held for as long as the helper is wanted: dropped, the helper is ended
    /// ([`crate::owned_launch::OwnedTree`]). It ends when `stream` does, too.
    pub ended: Pin<Box<dyn std::future::Future<Output = io::Result<ExitStatus>> + Send>>,
}

/// Why there is no helper.
#[derive(Debug, thiserror::Error)]
pub enum Unstarted {
    #[error("nowhere for the helper to connect to: {0}")]
    Listen(#[source] io::Error),
    #[error("the helper could not be launched: {0}")]
    Launch(#[source] io::Error),
    #[error("the helper ended before it connected: {0}")]
    Ended(ExitStatus),
    #[error("whether the helper still runs could not be read: {0}")]
    Unwatched(#[source] io::Error),
    #[error("the helper's connection could not be handed over: {0}")]
    Handover(#[source] io::Error),
}

/// Launch `program` and wait for it to connect back, or to end. `dir` is where the owner's socket is made on an OS that
/// has them: a directory of this user's own. A connection that does not present `secret` is dropped, however long it
/// says nothing, and holds up nothing. Dropped before it connects, this ends the helper.
pub async fn start(program: &Path, outputs: Outputs, dir: &Path, secret: Secret) -> Result<Helper, Unstarted> {
    start_as(&mut Command::new(program), outputs, dir, secret).await
}

async fn start_as(command: &mut Command, outputs: Outputs, dir: &Path, secret: Secret) -> Result<Helper, Unstarted> {
    let listener = os::Listener::bind(dir).await.map_err(Unstarted::Listen)?;
    command.env(OWNER, listener.address()).env(SECRET, secret.words());
    let mut ended: Pin<Box<dyn std::future::Future<Output = io::Result<ExitStatus>> + Send>> = Box::pin(launch(command, outputs).map_err(Unstarted::Launch)?.wait());
    let mut strangers = tokio::task::JoinSet::new(); // whoever connected and has not presented the secret; dropped with this call
    loop {
        tokio::select! {
            exit = &mut ended => return Err(exit.map_or_else(Unstarted::Unwatched, Unstarted::Ended)),
            arrived = listener.accept() => {
                let mut stream = arrived.map_err(Unstarted::Listen)?;
                strangers.spawn(async move {
                    let mut presented = [0; 64];
                    stream.read_exact(&mut presented).await.ok()?; // it hung up or never spoke whole: not the helper
                    (presented.as_slice() == secret.words().as_bytes()).then_some(stream)
                });
            }
            Some(answered) = strangers.join_next() => {
                if let Ok(Some(stream)) = answered {
                    return Ok(Helper { stream: os::blocking(stream).map_err(Unstarted::Handover)?, ended });
                }
            }
        }
    }
}

/// The helper's side: connect to the owner that launched this process. `None` when nothing launched it so.
pub async fn owner() -> Option<io::Result<Stream>> {
    let (address, secret) = (std::env::var(OWNER).ok()?, std::env::var(SECRET).ok()?);
    Some(async {
        let mut stream = os::dial(&address).await?;
        stream.write_all(secret.as_bytes()).await?;
        os::blocking(stream)
    }.await)
}

/// A socket file of this launch's own, gone once the helper has connected or the launch failed.
#[cfg(unix)]
mod os {
    use super::{io, Path};
    pub use std::os::unix::net::UnixStream as Stream;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::net::{UnixListener, UnixStream};

    pub(super) struct Listener {
        listener: UnixListener,
        path: PathBuf,
    }

    impl Listener {
        pub(super) async fn bind(dir: &Path) -> io::Result<Self> {
            static MADE: AtomicU64 = AtomicU64::new(0);
            std::fs::create_dir_all(dir)?;
            let path = dir.join(format!("own-{}-{}.sock", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
            // left by a dead process that had this id: nobody listens there now
            match std::fs::remove_file(&path) {
                Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(why),
                _ => {}
            }
            Ok(Self { listener: UnixListener::bind(&path)?, path })
        }

        pub(super) fn address(&self) -> &std::ffi::OsStr {
            self.path.as_os_str()
        }

        pub(super) async fn accept(&self) -> io::Result<UnixStream> {
            self.listener.accept().await.map(|(stream, _)| stream)
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            match std::fs::remove_file(&self.path) {
                Ok(()) | Err(_) => {} // one left behind is a name nobody listens at, and the next `bind` of it removes it
            }
        }
    }

    pub(super) async fn dial(address: &str) -> io::Result<UnixStream> {
        UnixStream::connect(address).await
    }

    pub(super) fn blocking(stream: UnixStream) -> io::Result<Stream> {
        let stream = stream.into_std()?;
        stream.set_nonblocking(false)?;
        Ok(stream)
    }
}

/// A loopback port the OS picks.
#[cfg(windows)]
mod os {
    use super::{io, Path};
    pub use std::net::TcpStream as Stream;
    use tokio::net::{TcpListener, TcpStream};

    pub(super) struct Listener {
        listener: TcpListener,
        address: String,
    }

    impl Listener {
        pub(super) async fn bind(_dir: &Path) -> io::Result<Self> {
            let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
            let address = listener.local_addr()?.to_string();
            Ok(Self { listener, address })
        }

        pub(super) fn address(&self) -> &std::ffi::OsStr {
            self.address.as_ref()
        }

        pub(super) async fn accept(&self) -> io::Result<TcpStream> {
            self.listener.accept().await.map(|(stream, _)| stream)
        }
    }

    pub(super) async fn dial(address: &str) -> io::Result<TcpStream> {
        TcpStream::connect(address).await
    }

    pub(super) fn blocking(stream: TcpStream) -> io::Result<Stream> {
        let stream = stream.into_std()?;
        stream.set_nonblocking(false)?;
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// This test binary, run again as the helper: it runs [`helper`] alone, which plays `part`.
    fn as_helper(part: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().expect("test: this binary"));
        command.args(["--exact", "own_helper::tests::helper", "--nocapture"]).env("OWN_HELPER_PART", part);
        command
    }

    /// The helper's side of the tests below; nothing when it is run as a test.
    #[tokio::test]
    async fn helper() {
        let Ok(part) = std::env::var("OWN_HELPER_PART") else { return };
        if part == "ends first" {
            std::process::exit(7);
        }
        if part == "stays away" {
            let mut watched = std::net::TcpStream::connect(std::env::var("OWN_HELPER_WATCHED").expect("helper: told where")).expect("helper: watched");
            watched.read_exact(&mut [0]).expect("helper: nobody speaks, and nothing but its end ends this");
        }
        let mut strangers = Vec::new(); // held to the end
        if part == "comes third" {
            let address = std::env::var(OWNER).expect("helper: told where");
            strangers.push(os::dial(&address).await.expect("helper: a stranger that says nothing"));
            let mut wrong = os::dial(&address).await.expect("helper: a stranger with something to say");
            wrong.write_all(&[b'0'; 64]).await.expect("helper: said");
            wrong.shutdown().await.expect("helper: no more"); // taken for the helper it reads as ended, and the test fails
            strangers.push(wrong);
        }
        let mut stream = owner().await.expect("helper: launched by an owner").expect("helper: the owner listens");
        stream.write_all(b"here").expect("helper: heard");
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).expect("helper: the owner's end"); // returns once the owner is gone
        std::process::exit(3);
    }

    fn outputs() -> Outputs {
        let sink = || tempfile::tempfile().expect("test: a file");
        Outputs::Files { stdout: sink(), stderr: sink() }
    }

    const SECRET: Secret = Secret([[7; 16]; 2]);

    // what this catches: a helper left running after its owner let its stream go (a call ended, a core died), or one whose
    // connection carries the secret into what the owner reads.
    #[tokio::test]
    async fn a_helper_connects_back_and_ends_with_its_stream() {
        let dir = tempfile::tempdir().expect("test: a dir");
        let Helper { mut stream, ended } = start_as(&mut as_helper("connects"), outputs(), dir.path(), SECRET).await.expect("test: started");
        let mut said = [0; 4];
        stream.read_exact(&mut said).expect("test: it speaks");
        assert_eq!(&said, b"here", "the owner reads the helper's words and not the secret");
        assert_eq!(std::fs::read_dir(dir.path()).expect("test: read").count(), 0, "the address is gone once it is used");
        drop(stream);
        assert_eq!(ended.await.expect("test: its exit").code(), Some(3), "it ended by itself");
    }

    // what this catches (Codex on #6601): a helper that runs and never connects, left running when its owner gives it up.
    #[tokio::test]
    async fn a_helper_that_never_connects_ends_when_it_is_given_up() {
        let dir = tempfile::tempdir().expect("test: a dir");
        let watch = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.expect("test: a port");
        let mut command = as_helper("stays away");
        command.env("OWN_HELPER_WATCHED", watch.local_addr().expect("test: where").to_string());
        let mut running = tokio::select! {
            _ = start_as(&mut command, outputs(), dir.path(), SECRET) => panic!("test: it never connects"),
            seen = watch.accept() => seen.expect("test: it runs").0, // and the start is dropped here
        };
        let end = running.read(&mut [0]).await;
        assert!(!matches!(end, Ok(said) if said > 0), "its own end is what closes this: {end:?}");
        assert_eq!(std::fs::read_dir(dir.path()).expect("test: read").count(), 0, "nothing is left on disk");
    }

    // what this catches: an owner that waits for a helper that is never coming.
    #[tokio::test]
    async fn a_helper_that_ends_first_is_the_error() {
        let dir = tempfile::tempdir().expect("test: a dir");
        match start_as(&mut as_helper("ends first"), outputs(), dir.path(), SECRET).await {
            Err(Unstarted::Ended(exit)) => assert_eq!(exit.code(), Some(7)),
            Err(other) => panic!("test: {other}"),
            Ok(_) => panic!("test: nobody connected"),
        }
        assert_eq!(std::fs::read_dir(dir.path()).expect("test: read").count(), 0, "nothing is left on disk");
    }

    // what this catches (Codex on 4f5d3eb3): an unexpected connection taken for the helper, or one that says nothing holding
    // the helper out. The helper brings both, and connects after them.
    #[tokio::test]
    async fn a_stranger_is_neither_taken_for_the_helper_nor_waited_for() {
        let dir = tempfile::tempdir().expect("test: a dir");
        let mut helper = start_as(&mut as_helper("comes third"), outputs(), dir.path(), SECRET).await.expect("test: the helper is taken");
        let mut said = [0; 4];
        helper.stream.read_exact(&mut said).expect("test: it speaks");
        assert_eq!(&said, b"here");
    }
}
