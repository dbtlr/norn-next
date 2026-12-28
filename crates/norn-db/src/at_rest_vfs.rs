//! The file layer an at-rest inspection opens through: SQLite's own, unable
//! to create or delete the database, its log or its journal.
//!
//! SQLite opens a write-ahead log with its create flag set whatever the
//! connection's flags say, and deletes one it finds beside an empty database.
//! A look at the files before the open cannot prevent either, because a
//! writer may close in between. So the refusal sits where the file is opened:
//! every named file opens read-only and only if it stands, and no file is
//! deleted. Reading, locking and shared memory are SQLite's own, so an
//! inspection still meets other connections as any reader does.
//!
//! **Shared memory is not held here.** SQLite opens `-shm` without asking this
//! layer, and would create it. The `readonly_shm` or `immutable` parameter an
//! open carries is what prevents that, so an open needs both.
//!
//! **This is the crate's one module allowed `unsafe`.** SQLite takes a file
//! layer only as a C structure of function pointers, and hands out a
//! connection's own file only as one ([`read_at`]).
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int};
use std::sync::OnceLock;

use rusqlite::ffi;

/// The name an open asks for this file layer by.
pub(crate) const NAME: &CStr = c"norn-at-rest";

type Open = unsafe extern "C" fn(
    *mut ffi::sqlite3_vfs,
    ffi::sqlite3_filename,
    *mut ffi::sqlite3_file,
    c_int,
    *mut c_int,
) -> c_int;

/// The default file layer's own open, set before this one is registered.
static DEFAULT_OPEN: OnceLock<Open> = OnceLock::new();

/// Make [`NAME`] available to opens in this process, once. The error is
/// SQLite's result code.
pub(crate) fn register() -> Result<(), c_int> {
    static REGISTERED: OnceLock<Result<(), c_int>> = OnceLock::new();
    *REGISTERED.get_or_init(|| {
        // SAFETY: a null name asks for the default layer. SQLite answers null
        // or a pointer to a structure that stays registered for the process.
        let default = unsafe { ffi::sqlite3_vfs_find(std::ptr::null()) };
        if default.is_null() {
            return Err(ffi::SQLITE_ERROR);
        }
        // SAFETY: non-null and valid, as above, and plain data. The one write
        // to it this workspace causes is to its `pNext`, by the registration
        // below, which runs after this copy and replaces the copy's own.
        let mut layer = unsafe { *default };
        let Some(open) = layer.xOpen else {
            return Err(ffi::SQLITE_ERROR);
        };
        DEFAULT_OPEN.get_or_init(|| open);
        layer.pNext = std::ptr::null_mut();
        layer.zName = NAME.as_ptr();
        layer.xOpen = Some(open_standing_read_only);
        layer.xDelete = Some(refuse_delete);
        // SAFETY: the structure is leaked, so it outlives every connection
        // SQLite opens through it, and SQLite owns its `pNext` from here. Its
        // remaining methods and `pAppData` are the default layer's own, which
        // read only fields copied with them. Zero keeps the default layer the
        // default.
        match unsafe { ffi::sqlite3_vfs_register(Box::into_raw(Box::new(layer)), 0) } {
            ffi::SQLITE_OK => Ok(()),
            code => Err(code),
        }
    })
}

/// Fill `bytes` from `connection`'s main file at `offset`, as it stands on the
/// disk, with no lock taken and no log read. What a shorter file does not hold
/// is zero.
pub(crate) fn read_at(
    connection: &rusqlite::Connection,
    bytes: &mut [u8],
    offset: usize,
) -> rusqlite::Result<()> {
    let failed = |code| rusqlite::Error::SqliteFailure(ffi::Error::new(code), None);
    let mut file: *mut ffi::sqlite3_file = std::ptr::null_mut();
    // SAFETY: the handle is an open connection's, borrowed for this call, and
    // this control writes one file pointer where it is told to.
    let code = unsafe {
        ffi::sqlite3_file_control(
            connection.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_FILE_POINTER,
            (&raw mut file).cast(),
        )
    };
    if code != ffi::SQLITE_OK {
        return Err(failed(code));
    }
    // SAFETY: SQLite answered its own file, which lives as long as the
    // connection, or null. An open file's methods are set and static.
    let read = unsafe { file.as_ref().and_then(|file| file.pMethods.as_ref()) }
        .and_then(|methods| methods.xRead)
        .ok_or_else(|| failed(ffi::SQLITE_CANTOPEN))?;
    let too_long = |_| failed(ffi::SQLITE_TOOBIG);
    let length = c_int::try_from(bytes.len()).map_err(too_long)?;
    let offset = i64::try_from(offset).map_err(too_long)?;
    // SAFETY: the method is the file's own, and the length is the buffer's.
    match unsafe { read(file, bytes.as_mut_ptr().cast(), length, offset) } {
        ffi::SQLITE_OK | ffi::SQLITE_IOERR_SHORT_READ => Ok(()),
        code => Err(failed(code)),
    }
}

/// Open a named file read-only, and only if it stands. SQLite reads the
/// answered flags back, so it knows a log opened here takes no write. A file
/// with no name is SQLite's own temporary, which stands outside the
/// database's directory and passes through.
///
/// # Safety
///
/// SQLite calls this under its `xOpen` contract, and every argument goes on
/// to the default layer's `xOpen` under that same contract.
unsafe extern "C" fn open_standing_read_only(
    layer: *mut ffi::sqlite3_vfs,
    name: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    answered: *mut c_int,
) -> c_int {
    let Some(open) = DEFAULT_OPEN.get() else {
        return ffi::SQLITE_CANTOPEN;
    };
    let flags = if name.is_null() {
        flags
    } else {
        const WRITING: c_int = ffi::SQLITE_OPEN_READWRITE
            | ffi::SQLITE_OPEN_CREATE
            | ffi::SQLITE_OPEN_EXCLUSIVE
            | ffi::SQLITE_OPEN_DELETEONCLOSE;
        (flags & !WRITING) | ffi::SQLITE_OPEN_READONLY
    };
    // SAFETY: the caller's own arguments, under the contract it called with.
    // `layer` is the copy registered above, holding every field the default
    // open reads from its own.
    unsafe { open(layer, name, file, flags, answered) }
}

/// Refuse to delete any file.
///
/// # Safety
///
/// Reads none of its arguments, so any call is sound.
unsafe extern "C" fn refuse_delete(
    _layer: *mut ffi::sqlite3_vfs,
    _name: *const c_char,
    _sync_directory: c_int,
) -> c_int {
    ffi::SQLITE_READONLY
}
