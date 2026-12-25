#![cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use continuum_host::confine::open_root;

use super::*;

/// A local host for one file. It records every range it was asked for, can go away after
/// sending `cut` bytes of a body (0: never), and answers as its [`Answers`] says.
/// It goes away only once the fetcher has said those bytes arrived ([`Seen`]), so what a cut
/// fetch holds is exact and no test waits on a clock.
#[derive(Clone)]
struct Host {
    file: Arc<Vec<u8>>,
    asked: Arc<Mutex<Vec<Option<String>>>>,
    cut: Arc<AtomicU64>,
    arrived: Arc<tokio::sync::Notify>,
    answers: Answers,
}

/// How a host answers an ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answers {
    /// What it was asked: the range of a ranged ask, the whole file otherwise.
    Asked,
    /// The whole file whatever was asked: a host that ignores `Range`.
    Whole,
    /// The asked range stopped one byte short, and said so.
    AShorterRange,
    /// The asked range, said to be of a file one byte longer.
    AnotherFile,
    /// Its first three bytes as a 206 nobody asked for.
    APart,
    /// 204 and no body.
    NoContent,
}

/// The size the tests' files have, and where a cut falls: one progress report in.
const FILE: usize = 6 << 20;
const CUT: u64 = PROGRESS_EVERY;

/// A progress sink that tells the host its first `CUT` bytes arrived.
struct Seen(Arc<tokio::sync::Notify>, u64);

impl ProgressSink for Seen {
    fn on_progress(&self, downloaded: u64, _total: Option<u64>) {
        if downloaded == self.1 + CUT {
            self.0.notify_one();
        }
    }
}

async fn serve(State(host): State<Host>, headers: HeaderMap) -> Response {
    let range = headers.get(header::RANGE).and_then(|value| value.to_str().ok());
    host.asked.lock().expect("test: the asks").push(range.map(str::to_owned));
    let span = range
        .filter(|_| host.answers != Answers::Whole)
        .and_then(|value| value.strip_prefix("bytes="))
        .and_then(|span| span.split_once('-'))
        .and_then(|(start, end)| Some((start.parse::<usize>().ok()?, end.parse::<usize>().ok()? + 1)));
    let (status, start, end) = match (host.answers, span) {
        (Answers::NoContent, _) => return Response::builder().status(StatusCode::NO_CONTENT).body(Body::empty()).expect("test: a response"),
        (Answers::APart, _) => (StatusCode::PARTIAL_CONTENT, 0, 3),
        (Answers::AShorterRange, Some((start, end))) => (StatusCode::PARTIAL_CONTENT, start, end - 1),
        (_, Some((start, end))) => (StatusCode::PARTIAL_CONTENT, start, end),
        (_, None) => (StatusCode::OK, 0, host.file.len()),
    };
    let total = host.file.len() + usize::from(host.answers == Answers::AnotherFile);
    let mut response = Response::builder().status(status).header(header::CONTENT_LENGTH, end - start);
    if status == StatusCode::PARTIAL_CONTENT {
        response = response.header(header::CONTENT_RANGE, format!("bytes {start}-{}/{total}", end - 1));
    }
    let cut = host.cut.load(Ordering::Relaxed) as usize;
    let body = if cut > 0 && cut < end - start {
        let sent = host.file[start..start + cut].to_vec();
        let arrived = Arc::clone(&host.arrived);
        Body::from_stream(futures_util::stream::unfold(Some(sent), move |sent| {
            let arrived = Arc::clone(&arrived);
            async move {
                match sent {
                    Some(sent) => Some((Ok(sent), None)),
                    None => {
                        arrived.notified().await;
                        Some((Err(io::Error::other("test: the host went away")), None))
                    }
                }
            }
        }))
    } else {
        Body::from(host.file[start..end].to_vec())
    };
    response.body(body).expect("test: a response")
}

impl Host {
    async fn of(file: &[u8], answers: Answers) -> (Self, String) {
        let host = Host { file: Arc::new(file.to_vec()), asked: Arc::default(), cut: Arc::default(), arrived: Arc::default(), answers };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("test: a port");
        let url = format!("http://{}/file", listener.local_addr().expect("test: its address"));
        let served = host.clone();
        let app = axum::Router::new().route("/file", axum::routing::get(serve)).with_state(served);
        tokio::spawn(async move { axum::serve(listener, app).await });
        (host, url)
    }

    /// The sink of a fetch that already holds `held` bytes and is about to be cut.
    fn seen(&self, held: u64) -> Seen {
        self.cut.store(CUT, Ordering::Relaxed);
        Seen(Arc::clone(&self.arrived), held)
    }

    fn asked(&self) -> Vec<Option<String>> {
        self.asked.lock().expect("test: the asks").clone()
    }
}

fn file_of(len: usize) -> (Vec<u8>, PartialIdentity) {
    let file: Vec<u8> = (0..len).map(|at| (at % 251) as u8).collect();
    let identity = PartialIdentity { sha256: Sha256::digest(&file).into(), length: len as u64 };
    (file, identity)
}

// what this catches: a fetch cut mid-file that starts over, or that trusts bytes it never synced.
// The second life must ask only for what the first did not fence, the placed file must be the
// asked content, and a third call must find it there and ask for nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_fetch_asks_next_time_only_for_what_is_missing() {
    let (file, identity) = file_of(FILE);
    let (host, url) = Host::of(&file, Answers::Asked).await;
    let home = tempfile::tempdir().expect("test: a dir");
    let dir = open_root(home.path()).expect("test: held");
    let ask = || Whole { url: &url, dir: &dir, name: Path::new("model.gguf"), identity };
    let fetcher = Downloader::default();

    let cut = fetcher.whole(ask(), &host.seen(0)).await;
    assert!(matches!(cut, Err(DownloadError::Http { .. })), "{cut:?}");
    assert!(!home.path().join("model.gguf").exists(), "a cut fetch has no name");

    host.cut.store(0, Ordering::Relaxed);
    let resumed = fetcher.whole(ask(), &NoopProgress).await.expect("test: the second life finishes");
    assert_eq!(host.asked(), vec![None, Some(format!("bytes={CUT}-{}", FILE - 1))], "only the hole is asked for");
    assert_eq!(resumed, Fetched { bytes: FILE as u64, over_network: FILE as u64 - CUT });
    assert_eq!(std::fs::read(home.path().join("model.gguf")).expect("test: placed"), file);

    let again = fetcher.whole(ask(), &NoopProgress).await.expect("test: already there");
    assert_eq!((again.over_network, host.asked().len()), (0, 2), "a file already there asks the host nothing");
}

// what this catches: a host that answers a ranged ask with the whole file from byte 0 (appended
// at the hole's offset), with a range that stops short, or with that range of a file of another
// length (the last two: Codex's review of #6564 at 76e65fbe6b). Each answer is refused before a
// byte of it is written, and what the first life fenced is still there, the hole still whole,
// for a host that answers what it is asked.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_is_not_the_asked_range_is_refused() {
    let (file, identity) = file_of(FILE);
    let home = tempfile::tempdir().expect("test: a dir");
    let dir = open_root(home.path()).expect("test: held");
    let fetcher = Downloader::default();
    let hole = vec![Some(format!("bytes={CUT}-{}", FILE - 1))];

    let (first, url) = Host::of(&file, Answers::Asked).await;
    let cut = fetcher.whole(Whole { url: &url, dir: &dir, name: Path::new("m"), identity }, &first.seen(0)).await;
    assert!(cut.is_err(), "{cut:?}");

    for (answers, status) in [(Answers::Whole, 200), (Answers::AShorterRange, 206), (Answers::AnotherFile, 206)] {
        let (other, url) = Host::of(&file, answers).await;
        let refused = fetcher.whole(Whole { url: &url, dir: &dir, name: Path::new("m"), identity }, &NoopProgress).await;
        assert!(matches!(refused, Err(DownloadError::RangeIgnored { start: CUT, status: said, .. }) if said == status), "{answers:?}: {refused:?}");
        assert_eq!(other.asked(), hole, "{answers:?}");
    }

    let (good, url) = Host::of(&file, Answers::Asked).await;
    let done = fetcher.whole(Whole { url: &url, dir: &dir, name: Path::new("m"), identity }, &NoopProgress).await.expect("test: finishes");
    assert_eq!((done.over_network, good.asked()), (FILE as u64 - CUT, hole));
}

// regression for Fable's review of #6564 (aec2400c44): with every range fenced and the content wrong,
// the older revision was unlinked before the sha256 was read, and the node kept neither.
// what this catches: bytes that are not the asked content given the file's name, an older revision
// at that name lost to bytes that failed their sha256, and one that outlives the verified new file.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_asked_content_gets_the_name_and_an_older_file_gives_way_to_it() {
    let (file, identity) = file_of(50_000);
    let (_host, url) = Host::of(&file, Answers::Asked).await;
    let home = tempfile::tempdir().expect("test: a dir");
    let dir = open_root(home.path()).expect("test: held");
    let fetcher = Downloader::default();
    let named = home.path().join("m");
    std::fs::write(&named, b"an older revision").expect("test: the old file"); // test setup, not a product write

    let other = PartialIdentity { sha256: [7; 32], length: identity.length };
    let wrong = fetcher.whole(Whole { url: &url, dir: &dir, name: Path::new("m"), identity: other }, &NoopProgress).await;
    assert!(matches!(wrong, Err(DownloadError::Partial { source: PartialError::DigestMismatch, .. })), "{wrong:?}");
    assert_eq!(std::fs::read(&named).expect("test: still there"), b"an older revision", "bytes of another content displace nothing");

    fetcher.whole(Whole { url: &url, dir: &dir, name: Path::new("m"), identity }, &NoopProgress).await.expect("test: the asked content");
    assert_eq!(std::fs::read(&named).expect("test: placed"), file);
}

// what this catches: file work asked of a runtime with one thread, which would stop every other
// task (or panic inside tokio) instead of being refused by name.
#[tokio::test]
async fn a_one_thread_runtime_is_refused_by_name() {
    let home = tempfile::tempdir().expect("test: a dir");
    let dir = open_root(home.path()).expect("test: held");
    let ask = Whole { url: "http://127.0.0.1:9/none", dir: &dir, name: Path::new("m"), identity: PartialIdentity { sha256: [0; 32], length: 1 } };
    assert!(matches!(Downloader::default().whole(ask, &NoopProgress).await, Err(DownloadError::OneThread)));
}

// what this catches: a file with no published digest left half-written at its name when the
// body failed, or fetched again when it is already there.
#[tokio::test(flavor = "multi_thread")]
async fn an_unpinned_file_lands_whole_or_not_at_all() {
    let (file, _) = file_of(FILE);
    let (host, url) = Host::of(&file, Answers::Asked).await;
    let home = tempfile::tempdir().expect("test: a dir");
    let dest = home.path().join("avatars/one.vrm");
    let fetcher = Downloader::default();

    let cut = fetcher.unpinned(&url, &dest, &host.seen(0)).await;
    assert!(cut.is_err() && !dest.exists(), "{cut:?}");
    let left: Vec<_> = std::fs::read_dir(home.path().join("avatars")).expect("test: the dir").collect();
    assert!(left.is_empty(), "a failed body leaves nothing: {left:?}");

    host.cut.store(0, Ordering::Relaxed);
    assert_eq!(fetcher.unpinned(&url, &dest, &NoopProgress).await.expect("test: lands"), FILE as u64);
    assert_eq!(std::fs::read(&dest).expect("test: placed"), file);
    assert_eq!(fetcher.unpinned(&url, &dest, &NoopProgress).await.expect("test: there"), FILE as u64);
    assert_eq!(host.asked().len(), 2, "a file already there asks the host nothing");
}

// regression for Codex's review of #6564 (76e65fbe6b): an unpinned ask took any 2xx, so a 206
// carrying three of a file's six bytes was placed at the name, and every later call found "the
// file" there and asked the host nothing.
// what this catches: a part of a body, or no content, given the name of a whole file.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_whole_body_gets_an_unpinned_name() {
    let (file, _) = file_of(6);
    let home = tempfile::tempdir().expect("test: a dir");
    let dest = home.path().join("avatars/one.vrm");
    let fetcher = Downloader::default();

    for (answers, status) in [(Answers::APart, 206), (Answers::NoContent, 204)] {
        let (host, url) = Host::of(&file, answers).await;
        let refused = fetcher.unpinned(&url, &dest, &NoopProgress).await;
        assert!(matches!(refused, Err(DownloadError::NotWhole { status: said, .. }) if said == status), "{answers:?}: {refused:?}");
        assert_eq!(host.asked(), vec![None], "{answers:?}: it was asked for the whole body");
        assert!(!home.path().join("avatars").exists(), "{answers:?}: a refused answer stages nothing");
    }

    let (_host, url) = Host::of(&file, Answers::Asked).await;
    assert_eq!(fetcher.unpinned(&url, &dest, &NoopProgress).await.expect("test: a whole body lands"), 6);
    assert_eq!(std::fs::read(&dest).expect("test: placed"), file);
}

// what this catches: FENCE_EVERY chosen without knowing what a fence costs. Prints what the disk
// takes per byte when it is fenced every 8, 32 and 128 MiB (a fence is a sync of the file and its
// record), so the constant is read against this node's disk; run with --nocapture to read it.
#[test]
fn a_fence_costs_what_this_says() {
    for every in [8u64 << 20, 32 << 20, 128 << 20] {
        let home = tempfile::tempdir().expect("test: a dir");
        let dir = open_root(home.path()).expect("test: held");
        let length = 256u64 << 20;
        let mut partial = Partial::open(&dir, PartialIdentity { sha256: [0; 32], length }).expect("test: opens");
        let block = vec![1u8; 8 << 20];
        let started = std::time::Instant::now();
        let mut unfenced = 0..0u64;
        for at in (0..length).step_by(block.len()) {
            partial.write_at(at, &block).expect("test: writes");
            unfenced.end = at + block.len() as u64;
            if unfenced.end - unfenced.start >= every {
                partial.fence(unfenced.start..unfenced.end).expect("test: fences");
                unfenced.start = unfenced.end;
            }
        }
        let took = started.elapsed();
        println!("fenced every {:>3} MiB: 256 MiB in {took:?} ({:.0} MiB/s)", every >> 20, 256.0 / took.as_secs_f64());
        assert!(partial.missing().is_empty());
    }
}
