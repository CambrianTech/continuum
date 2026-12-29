//! Positioned reads and writes: at an absolute offset without depending on the file cursor
//! (pread/pwrite semantics), so concurrent readers or writers of one handle never race. What
//! differs by OS is the single positioned call; the exact-fill and write-all loops are here once.

use std::fs::File;
use std::io;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Reads up to `buf.len()` bytes at `offset`; `Ok(0)` at end of file.
pub fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    os::read_at(file, buf, offset)
}

/// Reads exactly `buf.len()` bytes at `offset`, or `UnexpectedEof` if the file ends first.
pub fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    let mut done = 0usize;
    while done < buf.len() {
        match os::read_at(file, &mut buf[done..], offset + done as u64) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "failed to fill whole buffer")),
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Writes all of `buf` at `offset`; the cursor is never consulted, so writers of disjoint
/// ranges of one handle may run at once (a ranged download's parallel streams).
pub fn write_all_at(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
    let mut done = 0usize;
    while done < buf.len() {
        match os::write_at(file, &buf[done..], offset + done as u64) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "failed to write whole buffer")),
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // what this catches: an exact fill at an offset, and UnexpectedEof (never a partial fill)
    // past the end, on whichever platform this runs.
    #[test]
    fn a_positioned_read_is_exact_and_eof_is_loud() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bank.bin");
        File::create(&path).unwrap().write_all(&[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let f = File::open(&path).unwrap();
        let mut buf = [0u8; 4];
        read_exact_at(&f, &mut buf, 2).unwrap();
        assert_eq!(buf, [3, 4, 5, 6]);
        let mut over = [0u8; 4];
        assert_eq!(read_exact_at(&f, &mut over, 6).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    // what this catches: writes at disjoint offsets land exactly where they were aimed,
    // out of order and past the current end, with no cursor between them.
    #[test]
    fn positioned_writes_land_at_their_offsets_in_any_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("part.bin");
        let f = std::fs::OpenOptions::new().create(true).truncate(true).read(true).write(true).open(&path).unwrap();
        write_all_at(&f, &[5, 6, 7, 8], 4).unwrap();
        write_all_at(&f, &[1, 2, 3, 4], 0).unwrap();
        let mut back = [0u8; 8];
        read_exact_at(&f, &mut back, 0).unwrap();
        assert_eq!(back, [1, 2, 3, 4, 5, 6, 7, 8]);
    }
}
