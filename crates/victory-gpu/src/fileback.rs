//! CPU-only storage backed by a temporary sparse file.
//!
//! These mappings are never imported into D3D12. They hold snapshot bytes
//! that the GPU does not read directly, so untouched ranges can remain
//! unallocated on NTFS instead of consuming the process's private commit.

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};

pub(crate) struct MappedStorage {
    at: MEMORY_MAPPED_VIEW_ADDRESS,
    #[cfg(test)]
    len: usize,
    sparse: bool,
    // Unmapped before this handle closes and deletes the temporary file.
    _file: File,
}

impl MappedStorage {
    pub(crate) fn new(folder: &Path, len: usize) -> io::Result<Self> {
        if len == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty file-backed CPU storage",
            ));
        }
        let file = tempfile::tempfile_in(folder)?;
        let sparse = enable_sparse(&file);
        file.set_len(len as u64)?;

        // SAFETY: our open, writable file has len zero-initialised bytes.
        // The view remains valid until Drop; the file stays open meanwhile.
        let at = unsafe {
            let section = CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                0,
                std::ptr::null(),
            );
            if section.is_null() {
                return Err(io::Error::last_os_error());
            }
            let at = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, len);
            let error = at.Value.is_null().then(io::Error::last_os_error);
            CloseHandle(section);
            if let Some(error) = error {
                return Err(error);
            }
            at
        };
        Ok(Self {
            at,
            #[cfg(test)]
            len,
            sparse,
            _file: file,
        })
    }

    pub(crate) fn as_ptr(&self) -> *const u8 {
        self.at.Value.cast()
    }

    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.at.Value.cast()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn sparse(&self) -> bool {
        self.sparse
    }
}

impl Drop for MappedStorage {
    fn drop(&mut self) {
        // SAFETY: this is the live view created by new, owned by this value.
        unsafe { UnmapViewOfFile(self.at) };
    }
}

fn enable_sparse(file: &File) -> bool {
    let mut returned = 0;
    // SAFETY: the handle is open for writing and this control has no input
    // or output buffer.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    ok != 0
}

#[cfg(test)]
fn allocated_bytes(stored: &MappedStorage, len: usize) -> u64 {
    use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
    use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
    use windows_sys::Win32::System::Ioctl::{
        FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES,
    };

    let input = FILE_ALLOCATED_RANGE_BUFFER {
        FileOffset: 0,
        Length: len as i64,
    };
    let mut ranges = vec![FILE_ALLOCATED_RANGE_BUFFER {
        FileOffset: 0,
        Length: 0,
    }; 64];
    let mut returned = 0;
    // SAFETY: the input and output buffers describe the file's byte range;
    // `returned` receives the number of output bytes written.
    let ok = unsafe {
        DeviceIoControl(
            stored._file.as_raw_handle(),
            FSCTL_QUERY_ALLOCATED_RANGES,
            &input as *const _ as *const _,
            std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>() as u32,
            ranges.as_mut_ptr() as *mut _,
            (ranges.len() * std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>()) as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        let error = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if error == ERROR_NO_MORE_FILES as i32 {
            return 0;
        }
        assert_ne!(error, ERROR_MORE_DATA as i32, "allocated range buffer was too small");
        panic!("querying allocated ranges failed: {}", std::io::Error::last_os_error());
    }
    ranges[..returned as usize / std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>()]
        .iter()
        .map(|range| range.Length as u64)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sparse_mirror_keeps_untouched_ranges_unallocated() {
        let folder = tempfile::tempdir().unwrap();
        let len = 64 << 20;
        let mut stored = MappedStorage::new(folder.path(), len).unwrap();
        assert!(stored.sparse());

        // SAFETY: the view owns exactly len writable bytes until stored drops.
        let bytes = unsafe { std::slice::from_raw_parts_mut(stored.as_mut_ptr(), len) };
        bytes[0] = 1;

        assert!(allocated_bytes(&stored, len) <= 1 << 20);
    }
}
