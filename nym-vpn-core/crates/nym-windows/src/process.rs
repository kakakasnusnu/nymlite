// Copyright 2016-2024 Mullvad VPN AB. All Rights Reserved.
// Copyright 2024 Nym Technologies SA <contact@nymtech.net>
// SPDX-License-Identifier: GPL-3.0-only

#![allow(clippy::undocumented_unsafe_blocks)] // Remove me if you dare

use std::{
    ffi::CStr,
    io, mem,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
};
use tokio::net::windows::named_pipe::NamedPipeServer;
use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, MODULEENTRY32, Module32First, Module32Next, PROCESSENTRY32W,
            Process32FirstW, Process32NextW,
        },
        Pipes::GetNamedPipeClientProcessId,
    },
};

/// A snapshot of process modules, threads, and heaps
pub struct ProcessSnapshot {
    handle: OwnedHandle,
}

impl ProcessSnapshot {
    /// Create a new process snapshot using `CreateToolhelp32Snapshot`
    pub fn new(flags: u32, process_id: u32) -> io::Result<ProcessSnapshot> {
        // SAFETY: `CreateToolhelp32Snapshot` should handle invalid flags and process IDs
        let snap = unsafe { CreateToolhelp32Snapshot(flags, process_id) };

        if snap == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(ProcessSnapshot {
                // SAFETY: `snap` is a valid handle since `CreateToolhelp32Snapshot` succeeded
                handle: unsafe { OwnedHandle::from_raw_handle(snap) },
            })
        }
    }

    /// Return an iterator over the modules in the snapshot
    pub fn modules(&self) -> ProcessSnapshotModules<'_> {
        let entry = MODULEENTRY32 {
            dwSize: mem::size_of::<MODULEENTRY32>() as u32,
            ..Default::default()
        };

        ProcessSnapshotModules {
            snapshot: self,
            iter_started: false,
            temp_entry: entry,
        }
    }

    /// Return an iterator over the processes in the snapshot
    pub fn processes(&self) -> ProcessSnapshotEntries<'_> {
        let entry = PROCESSENTRY32W {
            dwSize: mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        ProcessSnapshotEntries {
            snapshot: self,
            iter_started: false,
            temp_entry: entry,
        }
    }
}

impl AsRawHandle for ProcessSnapshot {
    fn as_raw_handle(&self) -> RawHandle {
        self.handle.as_raw_handle()
    }
}

/// Description of a snapshot module entry. See `MODULEENTRY32`
pub struct ModuleEntry {
    /// Module name
    pub name: String,
    /// Module base address (in the owning process)
    pub base_address: *const u8,
    /// Size of the module (in bytes)
    pub size: usize,
}

/// Module iterator for [ProcessSnapshot]
pub struct ProcessSnapshotModules<'a> {
    snapshot: &'a ProcessSnapshot,
    iter_started: bool,
    temp_entry: MODULEENTRY32,
}

impl Iterator for ProcessSnapshotModules<'_> {
    type Item = io::Result<ModuleEntry>;

    fn next(&mut self) -> Option<io::Result<ModuleEntry>> {
        if self.iter_started {
            // SAFETY: `self.snapshot` is a valid pointer, and `temp_entry` is a valid `MODULEENTRY32`
            if unsafe { Module32Next(self.snapshot.as_raw_handle(), &raw mut self.temp_entry) } == 0
            {
                let last_error = io::Error::last_os_error();

                return if last_error.raw_os_error().unwrap() as u32 == ERROR_NO_MORE_FILES {
                    None
                } else {
                    Some(Err(last_error))
                };
            }
        } else {
            // SAFETY: `self.snapshot` is a valid pointer, and `temp_entry` is a valid `MODULEENTRY32`
            if unsafe { Module32First(self.snapshot.as_raw_handle(), &raw mut self.temp_entry) }
                == 0
            {
                return Some(Err(io::Error::last_os_error()));
            }
            self.iter_started = true;
        }

        let cstr_ref = &self.temp_entry.szModule[0];
        // SAFETY: `szModule` is a null-terminated C string
        let cstr = unsafe { CStr::from_ptr(cstr_ref) };
        Some(Ok(ModuleEntry {
            name: cstr.to_string_lossy().into_owned(),
            base_address: self.temp_entry.modBaseAddr,
            size: self.temp_entry.modBaseSize as usize,
        }))
    }
}

/// Description of a snapshot process entry. See `PROCESSENTRY32W`
pub struct ProcessEntry {
    /// Process identifier
    pub pid: u32,
    /// Process identifier of the parent process
    pub parent_pid: u32,
}

/// Process iterator for [ProcessSnapshot]
pub struct ProcessSnapshotEntries<'a> {
    snapshot: &'a ProcessSnapshot,
    iter_started: bool,
    temp_entry: PROCESSENTRY32W,
}

impl Iterator for ProcessSnapshotEntries<'_> {
    type Item = io::Result<ProcessEntry>;

    fn next(&mut self) -> Option<io::Result<ProcessEntry>> {
        if self.iter_started {
            // SAFETY: `self.snapshot` is a valid pointer, and `temp_entry` is a valid `PROCESSENTRY32W`
            if unsafe { Process32NextW(self.snapshot.as_raw_handle(), &raw mut self.temp_entry) }
                == 0
            {
                let last_error = io::Error::last_os_error();

                return if last_error.raw_os_error().unwrap() as u32 == ERROR_NO_MORE_FILES {
                    None
                } else {
                    Some(Err(last_error))
                };
            }
        } else {
            // SAFETY: `self.snapshot` is a valid pointer, and `temp_entry` is a valid `PROCESSENTRY32W`
            if unsafe { Process32FirstW(self.snapshot.as_raw_handle(), &raw mut self.temp_entry) }
                == 0
            {
                return Some(Err(io::Error::last_os_error()));
            }
            self.iter_started = true;
        }

        Some(Ok(ProcessEntry {
            pid: self.temp_entry.th32ProcessID,
            parent_pid: self.temp_entry.th32ParentProcessID,
        }))
    }
}

/// A certificate process verifier based on the process id.
pub struct ProcessCertVerifier {
    /// Process ID
    pub pid: u32,
}

impl TryFrom<&NamedPipeServer> for ProcessCertVerifier {
    type Error = Error;

    fn try_from(named_pipe_server: &NamedPipeServer) -> Result<Self, Self::Error> {
        let mut pid: u32 = 0;
        if unsafe { GetNamedPipeClientProcessId(named_pipe_server.as_raw_handle(), &mut pid) } == 0
        {
            return Err(Error::GetNamedPipeClientProcessId(
                windows::core::Error::from_thread(),
            ));
        };

        Ok(Self { pid })
    }
}

impl ProcessCertVerifier {
    /// Full path of this process's executable image, via
    /// `QueryFullProcessImageNameW` with `PROCESS_QUERY_LIMITED_INFORMATION`
    /// (works cross-integrity for a SYSTEM daemon inspecting a user
    /// process). Used by the NymLite IPC client-location check.
    pub fn exe_path(&self) -> Result<std::path::PathBuf, Error> {
        process_exe_path(self.pid)
    }

    pub fn verify_certificate_signature(
        &self,
        nym_certificate_serial_number: &str,
    ) -> Result<(), Error> {
        let context = verifysign::verify_pid(self.pid).map_err(Error::Verification)?;
        let signer_serial = context.serial().ok_or(Error::NoSerialNumber)?;
        if signer_serial != nym_certificate_serial_number {
            Err(Error::SerialNumberMismatch)
        } else {
            Ok(())
        }
    }
}

/// Full path of the executable image for `pid`. NymLite addition: used
/// for client-location IPC authentication in `nym-ipc`.
pub fn process_exe_path(pid: u32) -> Result<std::path::PathBuf, Error> {
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: pid is a process id obtained from the kernel
    // (GetNamedPipeClientProcessId or the caller's own pid); the
    // limited-information access right needs no elevation.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .map_err(Error::OpenProcess)?;
    let mut buf = vec![0u16; 1024];
    loop {
        let mut len = buf.len() as u32;
        // SAFETY: buf/len describe a writable u16 buffer of len elements.
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle,
                Default::default(),
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        };
        match ok {
            Ok(()) => {
                let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
                buf.truncate(len as usize);
                return Ok(std::path::PathBuf::from(String::from_utf16_lossy(&buf)));
            }
            Err(e)
                if e.code()
                    == windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER.to_hresult()
                    && buf.len() < 32768 =>
            {
                // Buffer too small: grow and retry.
                buf.resize(buf.len() * 2, 0);
            }
            Err(e) => {
                let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
                return Err(Error::QueryImage(e));
            }
        }
    }
}

/// Errors returned by some functions in this module.
#[derive(thiserror::Error, Debug)]
pub enum Error {
    /// Error returned from `GetNamedPipeClientProcessIdFailed`
    #[error("failed to get client PID")]
    GetNamedPipeClientProcessId(#[source] windows::core::Error),

    /// Certificate signature verification failure
    #[error("failed to verify the certificate signatures {0:?}")]
    Verification(verifysign::Error),

    /// No serial number found in signature
    #[error("no serial number found in signature")]
    NoSerialNumber,

    /// Serial number mismatch
    #[error("serial number of certificate signature is not from Nym")]
    SerialNumberMismatch,

    /// OpenProcess failed
    #[error("failed to open process {0:?}")]
    OpenProcess(#[source] windows::core::Error),

    /// QueryFullProcessImageNameW failed
    #[error("failed to query process image path {0:?}")]
    QueryImage(#[source] windows::core::Error),

    /// Client executable is not at the expected location
    /// (NymLite client-location check in `nym-ipc`)
    #[error("client process is not the expected sibling client binary")]
    ClientLocationMismatch,
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};

    use super::*;

    #[tokio::test]
    async fn deny_unsigned() {
        let pipe_name = PathBuf::from(r"\\.\pipe\nym-vpn-testing");
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pipe_name)
            .unwrap();
        let _client = ClientOptions::new()
            .read(true)
            .write(true)
            .open(&pipe_name)
            .unwrap();

        let client_process = ProcessCertVerifier::try_from(&server).unwrap();
        let result = client_process.verify_certificate_signature("dummy");

        // needed for some reason on windows, otherwise the test blocks
        drop(server);

        assert!(matches!(
            result.unwrap_err(),
            Error::Verification(verifysign::Error::Unsigned)
        ))
    }
}
