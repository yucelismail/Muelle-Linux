//! What the log says about an interface that stopped answering: what it was
//! doing, noted by the dock itself, and what its thread waits for, which the
//! guard asks Windows. Without them a hang leaves no trace of its cause (#387).

use std::{ffi::c_void, sync::Mutex};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            Diagnostics::Debug::{
                CloseThreadWaitChainSession, GetThreadWaitChain,
                OPEN_THREAD_WAIT_CHAIN_SESSION_FLAGS, OpenThreadWaitChainSession,
                WAIT_CHAIN_THREAD_OPTIONS, WAITCHAIN_NODE_INFO, WCT_MAX_NODE_COUNT,
                WCT_OUT_OF_PROC_COM_FLAG, WCT_OUT_OF_PROC_CS_FLAG, WCT_OUT_OF_PROC_FLAG,
                WctAlpcType, WctComActivationType, WctComType, WctCriticalSectionType,
                WctMutexType, WctProcessWaitType, WctSendMessageType, WctSmbIoType,
                WctSocketIoType, WctStatusBlocked, WctStatusRunning, WctThreadType,
                WctThreadWaitType,
            },
            Threading::{
                CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenProcess,
                PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
                RegisterWaitForSingleObject, SetEvent, WT_EXECUTEDEFAULT,
            },
        },
    },
    core::{BOOL, HSTRING, Owned, PWSTR},
};

/// What the interface thread is doing; empty between messages.
static DOING: Mutex<&'static str> = Mutex::new("");

/// Notes `what` as the thing being done; returns what was before it.
pub fn doing(what: &'static str) -> &'static str {
    DOING
        .lock()
        .map_or("", |mut doing| std::mem::replace(&mut *doing, what))
}

fn hung_event(pid: u32) -> HSTRING {
    HSTRING::from(format!("Local\\Muelle.Hung.{pid}"))
}

/// Has a thread of the system's pool answer the guard's [`ask`]: the interface
/// cannot. For the life of the process; no thread waits meanwhile.
pub fn answer() -> windows::core::Result<()> {
    // SAFETY: The event is never closed, so it outlives its wait, and the
    // callback uses no pointer.
    unsafe {
        let event = CreateEventW(None, false, false, &hung_event(std::process::id()))?;
        let mut wait = HANDLE::default();
        RegisterWaitForSingleObject(
            &mut wait,
            event,
            Some(answered),
            None,
            INFINITE,
            WT_EXECUTEDEFAULT,
        )
    }
}

unsafe extern "system" fn answered(_: *mut c_void, _: bool) {
    let doing = DOING.lock().map_or("?", |doing| *doing);
    muelle_shell::log::line(&if doing.is_empty() {
        "bloqueo: la interfaz estaba entre dos acciones".to_owned()
    } else {
        format!("bloqueo: la interfaz estaba en «{doing}»")
    });
    muelle_shell::log::flush();
}

/// From the guard: has the dock `pid` log what it was doing, and logs what its
/// interface `thread` waits for.
pub fn explain(pid: u32, thread: u32) {
    // SAFETY: The name only contains a PID; the handle is closed on return.
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &hung_event(pid)) {
            let event = Owned::new(event);
            let _ = SetEvent(*event);
        }
    }
    let waits = wait_chain(thread).unwrap_or_else(|error| format!("no se pudo leer: {error}"));
    muelle_shell::log::line(&format!("bloqueo: la interfaz espera a: {waits}"));
}

/// What `thread` waits for, and what that waits for in turn, across processes.
fn wait_chain(thread: u32) -> windows::core::Result<String> {
    let mut nodes = [WAITCHAIN_NODE_INFO::default(); WCT_MAX_NODE_COUNT as usize];
    let mut count = WCT_MAX_NODE_COUNT;
    let mut cycle = BOOL::default();
    // SAFETY: A synchronous query into arrays of the stated size; the session
    // is closed once.
    let read = unsafe {
        let session = OpenThreadWaitChainSession(OPEN_THREAD_WAIT_CHAIN_SESSION_FLAGS(0), None);
        if session.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        let read = GetThreadWaitChain(
            session,
            None,
            WAIT_CHAIN_THREAD_OPTIONS(
                WCT_OUT_OF_PROC_FLAG.0 | WCT_OUT_OF_PROC_COM_FLAG.0 | WCT_OUT_OF_PROC_CS_FLAG.0,
            ),
            thread,
            &raw mut count,
            nodes.as_mut_ptr(),
            &raw mut cycle,
        );
        CloseThreadWaitChainSession(session);
        read
    };
    read?;
    let count = (count as usize).min(nodes.len());
    let mut chain: Vec<String> = nodes[..count].iter().map(describe).collect();
    if cycle.as_bool() {
        chain.push("(bloqueo mutuo)".into());
    }
    Ok(chain.join(" > "))
}

fn describe(node: &WAITCHAIN_NODE_INFO) -> String {
    let status = node.ObjectStatus;
    if node.ObjectType == WctThreadType {
        // SAFETY: The type says which member of the union is set.
        let thread = unsafe { node.Anonymous.ThreadObject };
        let state = match status {
            s if s == WctStatusBlocked => "bloqueado".to_owned(),
            s if s == WctStatusRunning => "en marcha".to_owned(),
            s => format!("estado {}", s.0),
        };
        return format!(
            "hilo {} de {} ({state})",
            thread.ThreadId,
            program(thread.ProcessId)
        );
    }
    let kind = match node.ObjectType {
        t if t == WctCriticalSectionType => "sección crítica",
        t if t == WctSendMessageType => "mensaje a otra ventana",
        t if t == WctMutexType => "mutex",
        t if t == WctAlpcType => "llamada ALPC",
        t if t == WctComType => "llamada COM",
        t if t == WctComActivationType => "activación COM",
        t if t == WctThreadWaitType => "fin de un hilo",
        t if t == WctProcessWaitType => "fin de un proceso",
        t if t == WctSocketIoType => "red",
        t if t == WctSmbIoType => "carpeta de red",
        t => return format!("objeto {} (estado {})", t.0, status.0),
    };
    kind.to_owned()
}

/// The file name alone: a full path may carry the user's name.
fn program(pid: u32) -> String {
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: The buffer has the stated size; the handle is closed once.
    let read = unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).and_then(|process| {
            let read = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &raw mut length,
            );
            let _ = CloseHandle(process);
            read
        })
    };
    let path = String::from_utf16_lossy(&path[..length as usize]);
    match path.rsplit('\\').next() {
        Some(name) if read.is_ok() => name.to_owned(),
        _ => format!("pid {pid}"),
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, thread, time::Duration};

    use windows::Win32::System::Threading::{
        CreateMutexW, GetCurrentThreadId, ReleaseMutex, WaitForSingleObject,
    };

    use super::*;

    #[test]
    fn the_wait_chain_names_what_a_blocked_thread_waits_for() -> anyhow::Result<()> {
        // SAFETY: The mutex outlives the thread, which is joined.
        let mutex = unsafe { Owned::new(CreateMutexW(None, true, None)?) };
        let handle = mutex.0 as isize;
        let (send, receive) = mpsc::channel();
        let blocked = thread::spawn(move || unsafe {
            let _ = send.send(GetCurrentThreadId());
            let mutex = HANDLE(handle as *mut _);
            WaitForSingleObject(mutex, 10_000);
            let _ = ReleaseMutex(mutex);
        });
        let id = receive.recv()?;
        thread::sleep(Duration::from_millis(200));
        let chain = wait_chain(id);
        unsafe { ReleaseMutex(*mutex)? };
        assert!(blocked.join().is_ok());
        let chain = chain?;
        println!("{chain}");
        assert!(
            chain.contains("mutex") && chain.contains("bloqueado"),
            "{chain}"
        );
        assert!(chain.contains(&format!("hilo {id} de muelle")), "{chain}");
        Ok(())
    }
}
