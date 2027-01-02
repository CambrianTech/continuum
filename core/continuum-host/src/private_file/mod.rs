//! **A secret this node makes for itself is a file only its owner reads, made once.**
//!
//! A key made at first use (a mind's record-signing key) has no operator to type it into a config file, so it
//! needs a store that can create. This is that store and nothing more: a directory only we can enter
//! ([`PrivateDir`]), and in it a file of exactly the secret's length ([`PrivateDir::held_or_made`]). The file is
//! private before a byte of the secret is written (its staging file is created owner-only), it is published
//! whole or not at all, and two makers racing end with one file and the same bytes (each use holds the key's own
//! lock file, so nobody reads while a publication holds its second name, and a publisher that died holding it
//! is finished by the next use). A file already at the name that is
//! not ours alone, not a plain file under one name, or not the right length is refused and never replaced: a
//! key that cannot be read is a fault someone must look at, not a reason to mint another identity.
//!
//! What differs by OS is how "ours alone" is made and checked (`os`): permission bits and the owning uid on
//! Unix; on Windows a protected DACL whose one entry grants this user, set when the directory is made and read
//! back from every handle before it is trusted (inherited profile permissions are never assumed).

use std::io::{self, Read};
use std::path::Path;

use cap_std::fs::Dir;

use crate::durable::Staging;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Bytes nobody prints: no `Display`, a `Debug` that shows nothing, and zeroed when dropped.
pub struct Secret<const N: usize>([u8; N]);

impl<const N: usize> Secret<N> {
    /// The bytes, for the one owner that turns them into a capability.
    pub fn expose(&self) -> &[u8; N] {
        &self.0
    }
}

impl<const N: usize> std::fmt::Debug for Secret<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl<const N: usize> Drop for Secret<N> {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

/// What about a directory or file makes it not private to us.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Why {
    #[error("it is not a directory")]
    NotADirectory,
    #[error("it is not a plain file (a link, or something else)")]
    NotAFile,
    #[error("others may read or change it")]
    OpenToOthers,
    #[error("it belongs to another user")]
    NotOurs,
    #[error("it has more than one name")]
    Linked,
    #[error("a secret's name is one plain lowercase file name: never a path, a staging file's name or a lock's")]
    NotAName,
    #[error("it holds {found} bytes, not the secret's length")]
    Length { found: u64 },
}

/// Why no secret was read or made. Never carries a byte of one.
#[derive(Debug, thiserror::Error)]
pub enum PrivateRefusal {
    #[error("what is there is not private to us: {0}")]
    NotPrivate(#[from] Why),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A directory only we can enter, held open: every file below is resolved against this handle.
#[derive(Debug)]
pub struct PrivateDir {
    dir: Dir,
}

impl PrivateDir {
    /// The directory at `path`, made owner-only if it is not there (its parent must exist). One that is there
    /// must already be ours alone and reached by no link; it is never re-permissioned.
    pub fn open_or_make(path: &Path) -> Result<Self, PrivateRefusal> {
        Ok(Self { dir: os::private_dir(path)? })
    }

    /// The secret at `name`: read if a maker already published it, otherwise made by `make`, written private
    /// and published whole. When another maker publishes first, theirs is returned and ours is dropped, so
    /// every caller holds the same bytes.
    pub fn held_or_made<const N: usize>(&self, name: &Path, make: impl FnOnce() -> [u8; N]) -> Result<Secret<N>, PrivateRefusal> {
        // one plain name, checked before anything is opened or made: a path would reach a child directory
        // nobody judged (Codex on #6802)
        let mut parts = name.components();
        let (Some(std::path::Component::Normal(plain)), None) = (parts.next(), parts.next()) else { return Err(Why::NotAName.into()) };
        // a name with one spelling on every filesystem: lowercase letters, digits, `.`, `-`, `_`, neither
        // beginning nor ending with a dot. A drive that folds case or drops a trailing dot would otherwise
        // let `record.key.LOCK` be this key's lock, or `record.key.` be the key (Codex on #6803). That rules
        // out a staging file's shape too (it begins with a dot), which recovery below may remove.
        let spelled_once = plain.to_str().is_some_and(|text| {
            let plain = text.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'_'));
            plain && !text.starts_with('.') && !text.ends_with('.')
        });
        // nor a name this directory keeps for itself: a lock's (Codex on #6802)
        if !spelled_once || crate::durable::is_staging_name(plain) || Path::new(plain).extension().is_some_and(|ends| ends == "lock") {
            return Err(Why::NotAName.into());
        }
        // one maker or reader of this name at a time: publishing holds a second name for a moment, and a reader
        // that met it would refuse a good key as linked
        let mut lock = plain.to_os_string(); // cold: a file name, once per key use
        lock.push(".lock");
        let _one_at_a_time = crate::durable::lock(&self.dir, Path::new(&lock), true)?;
        if let Some(held) = self.held(name)? {
            return Ok(held);
        }
        let made = Secret(make());
        let mut staged = Staging::opened(&self.dir, os::create_private)?;
        staged.write_all(made.expose())?;
        match staged.publish_new(name) {
            Ok(()) => Ok(made),
            Err(taken) if taken.kind() == io::ErrorKind::AlreadyExists => self.held(name)?.ok_or(PrivateRefusal::Io(taken)),
            Err(failed) => Err(failed.into()),
        }
    }

    fn held<const N: usize>(&self, name: &Path) -> Result<Option<Secret<N>>, PrivateRefusal> {
        let Some((mut file, names)) = os::open_private(&self.dir, name)? else { return Ok(None) };
        if names != 1 {
            self.end_dead_publication(name, file)?;
            file = match os::open_private(&self.dir, name)? {
                Some((alone, 1)) => alone,
                _ => return Err(Why::Linked.into()),
            };
        }
        let found = file.metadata()?.len();
        if found != N as u64 {
            return Err(Why::Length { found }.into());
        }
        let mut secret = Secret([0; N]);
        file.read_exact(&mut secret.0)?;
        Ok(Some(secret))
    }

    /// A publisher that died between giving the key its name and removing its staging name left the key with
    /// two (Codex on #6802). We hold the key's lock, so no publisher lives: a staging name in this directory that
    /// is this very file is that leftover and nothing else, and it is removed, durably. Any other second name
    /// is left where it is, and the caller still refuses the key as linked.
    fn end_dead_publication(&self, name: &Path, key: cap_std::fs::File) -> Result<(), PrivateRefusal> {
        let key = crate::file_identity::of(&key.into_std())?;
        for entry in self.dir.entries()? {
            let entry = entry?;
            let alias = entry.file_name();
            // never the key's own name, and only a staging name; nothing else in here is looked at
            if alias == name.as_os_str() || !crate::durable::is_staging_name(&alias) {
                continue;
            }
            let staged = match entry.open() {
                Ok(staged) => staged,
                // another key's maker finished and removed its own staging file while we listed
                Err(gone) if gone.kind() == io::ErrorKind::NotFound => continue,
                Err(failed) => return Err(failed.into()),
            };
            if crate::file_identity::of(&staged.into_std())? == key {
                self.dir.remove_file(&alias)?;
            }
        }
        crate::durable::fence_existing(&self.dir, name)?;
        Ok(())
    }
}

mod tests;
