//! What each batch file started, kept in a Windows job object. A batch file
//! usually exits right after opening its programs, and nothing else then ties
//! those programs to it.

use std::{
    collections::{HashMap, hash_map::Entry},
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::Child,
    ptr,
    sync::Mutex,
};

use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{ERROR_MORE_DATA, GetLastError},
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
        QueryInformationJobObject,
    },
};

/// By program. Closing a job, also by quitting Connect, leaves its processes running.
static JOBS: Mutex<Option<HashMap<Uuid, OwnedHandle>>> = Mutex::new(None);

/// Follows what a just spawned batch file starts from here on. Call it right
/// after spawning, well before `cmd.exe` gets to the file's first line.
///
/// Each start adds to the same job. A second one may only open a tab in the
/// browser that the first one started, which must still be found.
pub fn track(program: Uuid, child: &Child) -> io::Result<()> {
    let mut jobs = JOBS.lock().unwrap_or_else(|error| error.into_inner());
    let job = match jobs.get_or_insert_default().entry(program) {
        Entry::Occupied(job) => job.into_mut(),
        Entry::Vacant(entry) => {
            let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            entry.insert(unsafe { OwnedHandle::from_raw_handle(job) })
        }
    };
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The processes still open from when Connect started this batch file.
pub fn processes(program: Uuid) -> Vec<u32> {
    let jobs = JOBS.lock().unwrap_or_else(|error| error.into_inner());
    let Some(job) = jobs.as_ref().and_then(|jobs| jobs.get(&program)) else {
        return Vec::new();
    };
    // JOBOBJECT_BASIC_PROCESS_ID_LIST: two u32 counts, then the ids as usize.
    const HEADER: usize = 8 / size_of::<usize>();
    let mut list = vec![0_usize; HEADER + 64];
    loop {
        let read = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicProcessIdList,
                list.as_mut_ptr().cast(),
                size_of_val(list.as_slice()) as u32,
                ptr::null_mut(),
            )
        };
        if read != 0 {
            break;
        }
        if unsafe { GetLastError() } != ERROR_MORE_DATA {
            return Vec::new();
        }
        list = vec![0; list.len() * 2];
    }
    let count = unsafe { *list.as_ptr().cast::<u32>().add(1) } as usize;
    list[HEADER..]
        .iter()
        .take(count)
        .map(|pid| *pid as u32)
        .collect()
}
