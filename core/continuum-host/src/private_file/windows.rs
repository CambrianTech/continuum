//! Ours alone, on Windows, is a DACL with one entry: full access for this process's user.
//!
//! The directory is created with that DACL, protected (it inherits nothing from the profile above it) and
//! inherited by what is made inside. Nothing is assumed from there: the directory's handle is read back and
//! must be protected and hold exactly that one entry, and every file is read back through its own handle before
//! a byte of a secret is written to it or read from it. An entry for anyone else, a missing DACL (everyone),
//! or a second entry is "open to others". The owner is judged too, since an owner may rewrite the DACL whatever
//! it says: it must be this user, or the owner this process's own token gives what it creates (the
//! Administrators group for an elevated process).

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::{addr_of_mut, null_mut};

use cap_std::fs::{Dir, File, OpenOptions};
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{EqualSid, GetAce, GetSecurityDescriptorControl, GetTokenInformation, TokenOwner, TokenUser, ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SE_DACL_PROTECTED, TOKEN_INFORMATION_CLASS, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::Storage::FileSystem::{CreateDirectoryW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{PrivateRefusal, Why};

/// `ACCESS_ALLOWED_ACE_TYPE` (winnt.h): the one kind of entry a private DACL holds.
const ALLOWED: u8 = 0;

/// Who this process is, as its token says: its user, and the owner the system gives what it creates (the user,
/// or the Administrators group for an elevated process). Each SID lives inside its buffer, which is kept whole.
struct User {
    held: Vec<u64>,
    owner: Vec<u64>,
}

impl User {
    fn current() -> io::Result<Self> {
        let mut token: HANDLE = null_mut();
        // SAFETY: the pseudo-handle of this process is always valid; `token` is a live out-pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let read = Self::told(token, TokenUser).and_then(|held| Ok(Self { held, owner: Self::told(token, TokenOwner)? }));
        // SAFETY: `token` was opened above and is closed once.
        unsafe { CloseHandle(token) };
        read
    }

    /// One fact of `token`, in a buffer aligned for the structure it holds (a pointer to a SID, then the SID).
    fn told(token: HANDLE, what: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
        let mut needed = 0u32;
        // SAFETY: a null buffer of length zero asks only for the length, written to `needed`.
        unsafe { GetTokenInformation(token, what, null_mut(), 0, &mut needed) };
        let mut held = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
        // SAFETY: `held` is at least `needed` bytes and pointer-aligned; `token` is open.
        if unsafe { GetTokenInformation(token, what, held.as_mut_ptr().cast(), needed, &mut needed) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(held)
    }

    /// The owner new objects of this process get by default.
    fn default_owner(&self) -> PSID {
        // SAFETY: `owner` was filled as a TOKEN_OWNER by GetTokenInformation and is never resized.
        unsafe { (*self.owner.as_ptr().cast::<TOKEN_OWNER>()).Owner }
    }

    fn sid(&self) -> PSID {
        // SAFETY: `held` was filled as a TOKEN_USER by GetTokenInformation and is never resized.
        unsafe { (*self.held.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    /// The SID in its string form (`S-1-5-21-...`), for a security descriptor's text.
    fn named(&self) -> io::Result<String> {
        let mut text = null_mut();
        // SAFETY: `sid` is this user's valid SID; `text` receives a LocalAlloc'd, NUL-terminated wide string.
        if unsafe { ConvertSidToStringSidW(self.sid(), &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `text` is NUL-terminated as the call above guarantees; it is read up to that NUL and freed once.
        let name = unsafe {
            let len = (0..).take_while(|&at| *text.add(at) != 0).count();
            let name = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            name
        };
        Ok(name)
    }
}

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect() // cold: a path, once per directory made
}

/// Whether the object behind `handle` grants access to this user and nobody else. A directory must also be
/// `protected`, so nothing above it can add an entry; a file made inside one carries the inherited entry alone.
fn ours_alone(handle: HANDLE, user: &User, protected: bool) -> Result<(), PrivateRefusal> {
    let mut read = Security { owner: null_mut(), dacl: null_mut(), descriptor: null_mut() };
    // SAFETY: `handle` is an open file or directory handle with READ_CONTROL; the out-pointers are live.
    let status = unsafe { GetSecurityInfo(handle, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &mut read.owner, null_mut(), &mut read.dacl, null_mut(), &mut read.descriptor) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32).into());
    }
    // SAFETY: `owner` and `dacl` point into `descriptor`, which stays allocated until the LocalFree below.
    let judged = unsafe { read.judged(user, protected) };
    // SAFETY: `descriptor` was allocated by GetSecurityInfo and is freed once.
    unsafe { LocalFree(read.descriptor) };
    Ok(judged?)
}

/// What an object's security descriptor says, as `GetSecurityInfo` hands it out: the owner and the DACL are
/// pointers into `descriptor`.
#[derive(Clone, Copy)]
struct Security {
    owner: PSID,
    dacl: *mut ACL,
    descriptor: PSECURITY_DESCRIPTOR,
}

impl Security {
    /// # Safety
    /// `owner` and `dacl` are each null or point to a valid SID and ACL inside the live `descriptor`.
    unsafe fn judged(&self, user: &User, protected: bool) -> Result<(), Why> {
        let Security { owner, dacl, descriptor } = *self;
        // an owner may rewrite the DACL whatever it says (implicit WRITE_DAC), so a foreign owner is not ours however
        // tight the entries are (Codex on #6803). Ours is this user, or the owner this process's token gives what it
        // creates: the Administrators group when elevated.
        if owner.is_null() || (EqualSid(owner, user.sid()) == 0 && EqualSid(owner, user.default_owner()) == 0) {
            return Err(Why::NotOurs);
        }
        // no DACL at all grants everyone everything
        if dacl.is_null() || (*dacl).AceCount != 1 {
            return Err(Why::OpenToOthers);
        }
        let (mut control, mut revision) = (0u16, 0u32);
        if GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) == 0 || (protected && control & SE_DACL_PROTECTED == 0) {
            return Err(Why::OpenToOthers);
        }
        let mut entry = null_mut();
        if GetAce(dacl, 0, &mut entry) == 0 {
            return Err(Why::OpenToOthers);
        }
        let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
        if (*entry).Header.AceType != ALLOWED {
            return Err(Why::OpenToOthers);
        }
        // an allow entry's SID begins at its `SidStart` field
        if EqualSid(addr_of_mut!((*entry).SidStart).cast(), user.sid()) == 0 {
            return Err(Why::NotOurs);
        }
        Ok(())
    }
}

pub(super) fn private_dir(path: &Path) -> Result<Dir, PrivateRefusal> {
    let user = User::current()?;
    // D: a DACL; P: protected, nothing inherited from above; one entry: Allow, inherited by the files and
    // directories inside (OICI), File All access, to this user
    let text = wide(std::ffi::OsStr::new(&format!("D:P(A;OICI;FA;;;{})", user.named()?)));
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `text` is a NUL-terminated wide string; `descriptor` receives a LocalAlloc'd descriptor.
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, &mut descriptor, null_mut()) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
    let at = wide(path.as_os_str());
    // SAFETY: `at` is a NUL-terminated wide path and `attributes` points at the live descriptor.
    let made = unsafe { CreateDirectoryW(at.as_ptr(), &attributes) };
    let failed = io::Error::last_os_error();
    // SAFETY: `descriptor` was allocated by the conversion above and is freed once.
    unsafe { LocalFree(descriptor) };
    if made == 0 && failed.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
        return Err(failed.into());
    }
    // the name itself must be a directory, not a junction or link to one; what we then hold is judged by its
    // own handle, so a directory already there is trusted only if it reads back as ours alone
    let named = std::fs::symlink_metadata(path)?;
    if !named.is_dir() || crate::file_links::names_another_place(&named) {
        return Err(Why::NotADirectory.into());
    }
    let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
    ours_alone(dir.as_raw_handle(), &user, true)?;
    Ok(dir)
}

/// A staging file nobody else can read: made inside the private directory, then read back through its own
/// handle before it is handed out to be written. One that does not read back private is removed.
pub(super) fn create_private(dir: &Dir, name: &str) -> io::Result<File> {
    let file = dir.open_with(name, OpenOptions::new().write(true).create_new(true))?;
    match User::current().map_err(PrivateRefusal::Io).and_then(|user| ours_alone(file.as_raw_handle(), &user, false)) {
        Ok(()) => Ok(file),
        Err(refused) => {
            drop(file);
            dir.remove_file(name)?;
            Err(match refused {
                PrivateRefusal::Io(failed) => failed,
                other => io::Error::new(io::ErrorKind::PermissionDenied, other),
            })
        }
    }
}

/// The private file at `name` and how many names it has, or `None` when nothing is there.
pub(super) fn open_private(dir: &Dir, name: &Path) -> Result<Option<(File, u64)>, PrivateRefusal> {
    let named = match dir.symlink_metadata(name) {
        Ok(named) => named,
        Err(absent) if absent.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(failed) => return Err(failed.into()),
    };
    if !named.is_file() {
        return Err(Why::NotAFile.into());
    }
    let file = dir.open(name)?;
    ours_alone(file.as_raw_handle(), &User::current()?, false)?;
    let mut facts = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` is open and `facts` is a live, correctly sized out-structure.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut facts) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(Some((file, u64::from(facts.nNumberOfLinks))))
}
