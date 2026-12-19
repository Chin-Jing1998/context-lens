use std::path::PathBuf;
use std::sync::Arc;

/// Watches local AI session and config directories and invokes `on_change`
/// when files are created, modified, or renamed.
pub struct FsWatcher {
    active: bool,
    #[cfg(target_os = "macos")]
    _inner: Option<macos::MacWatcher>,
    #[cfg(not(target_os = "macos"))]
    abort: Option<tokio::task::AbortHandle>,
}

impl FsWatcher {
    pub fn start(paths: Vec<PathBuf>, on_change: Arc<dyn Fn(&'static str) + Send + Sync>) -> Self {
        let existing: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
        if existing.is_empty() {
            return Self::inactive();
        }

        #[cfg(target_os = "macos")]
        {
            match macos::MacWatcher::start(&existing, on_change) {
                Some(inner) => Self {
                    active: true,
                    _inner: Some(inner),
                },
                None => Self::inactive(),
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            let abort = fallback::spawn_poll_watcher(existing, on_change);
            Self {
                active: true,
                abort: Some(abort),
            }
        }
    }

    pub fn inactive() -> Self {
        Self {
            active: false,
            #[cfg(target_os = "macos")]
            _inner: None,
            #[cfg(not(target_os = "macos"))]
            abort: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }
}

#[cfg(not(target_os = "macos"))]
impl Drop for FsWatcher {
    fn drop(&mut self) {
        if let Some(handle) = self.abort.take() {
            handle.abort();
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, c_char, c_void};
    use std::path::PathBuf;
    use std::ptr;
    use std::sync::Arc;

    type CFTypeRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFStringRef = *const c_void;
    type FSEventStreamRef = *mut c_void;
    type DispatchQueueRef = *mut c_void;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_FSEVENT_STREAM_EVENT_ID_SINCE_NOW: u64 = 0xFFFF_FFFF_FFFF_FFFF;
    const K_FSEVENT_STREAM_CREATE_FLAG_NO_DEFER: u32 = 0x0000_0002;
    const K_FSEVENT_STREAM_CREATE_FLAG_FILE_EVENTS: u32 = 0x0000_0010;

    #[repr(C)]
    struct FSEventStreamContext {
        version: isize,
        info: *mut c_void,
        retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
        release: Option<unsafe extern "C" fn(*const c_void)>,
        copy_description: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    }

    type FSEventStreamCallback = unsafe extern "C" fn(
        stream_ref: *const c_void,
        client_call_back_info: *mut c_void,
        num_events: usize,
        event_paths: *mut c_void,
        event_flags: *const u32,
        event_ids: *const u64,
    );

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFStringCreateWithBytes(
            alloc: CFTypeRef,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFArrayCreate(
            allocator: CFTypeRef,
            values: *const CFTypeRef,
            num_values: isize,
            callbacks: *const c_void,
        ) -> CFArrayRef;
        static kCFTypeArrayCallBacks: c_void;
    }

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn FSEventStreamCreate(
            allocator: CFTypeRef,
            callback: FSEventStreamCallback,
            context: *mut FSEventStreamContext,
            paths_to_watch: CFArrayRef,
            since_when: u64,
            latency: f64,
            flags: u32,
        ) -> FSEventStreamRef;
        fn FSEventStreamSetDispatchQueue(stream: FSEventStreamRef, queue: DispatchQueueRef);
        fn FSEventStreamStart(stream: FSEventStreamRef) -> u8;
        fn FSEventStreamStop(stream: FSEventStreamRef);
        fn FSEventStreamInvalidate(stream: FSEventStreamRef);
        fn FSEventStreamRelease(stream: FSEventStreamRef);
    }

    unsafe extern "C" {
        fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> DispatchQueueRef;
        fn dispatch_release(object: DispatchQueueRef);
    }

    struct CallbackBox {
        on_change: Arc<dyn Fn(&'static str) + Send + Sync>,
    }

    pub(super) fn is_relevant_event_path(path: &str) -> bool {
        let lower = path.to_ascii_lowercase();
        !(lower.ends_with("-shm")
            || lower.ends_with(".tmp")
            || lower.ends_with(".lock")
            || lower.ends_with(".ds_store")
            || lower.ends_with("cost-history.json")
            || lower.ends_with("official-prices.json")
            || lower.ends_with("config.undo.json"))
    }

    unsafe extern "C" fn fs_callback(
        _stream_ref: *const c_void,
        info: *mut c_void,
        num_events: usize,
        event_paths: *mut c_void,
        _event_flags: *const u32,
        _event_ids: *const u64,
    ) {
        if info.is_null() || num_events == 0 || event_paths.is_null() {
            return;
        }
        let ptrs =
            unsafe { std::slice::from_raw_parts(event_paths as *const *const c_char, num_events) };
        let has_relevant = ptrs.iter().any(|&p| {
            !p.is_null()
                && unsafe { CStr::from_ptr(p) }
                    .to_str()
                    .is_ok_and(is_relevant_event_path)
        });
        if !has_relevant {
            return;
        }
        let cb = unsafe { &*(info as *const CallbackBox) };
        (cb.on_change)("fs");
    }

    unsafe extern "C" fn release_ctx(info: *const c_void) {
        if !info.is_null() {
            unsafe {
                drop(Box::from_raw(info as *mut CallbackBox));
            }
        }
    }

    pub struct MacWatcher {
        stream: FSEventStreamRef,
        queue: DispatchQueueRef,
    }

    // FSEventStream + GCD serial queue handles are thread-safe to drop from any thread.
    unsafe impl Send for MacWatcher {}
    unsafe impl Sync for MacWatcher {}

    impl MacWatcher {
        pub fn start(
            paths: &[PathBuf],
            on_change: Arc<dyn Fn(&'static str) + Send + Sync>,
        ) -> Option<Self> {
            unsafe {
                let mut cf_strings: Vec<CFTypeRef> = Vec::with_capacity(paths.len());
                for p in paths {
                    let s = p.to_string_lossy();
                    let cf = CFStringCreateWithBytes(
                        ptr::null(),
                        s.as_ptr(),
                        s.len() as isize,
                        K_CF_STRING_ENCODING_UTF8,
                        0,
                    );
                    if !cf.is_null() {
                        cf_strings.push(cf);
                    }
                }
                if cf_strings.is_empty() {
                    return None;
                }
                let arr = CFArrayCreate(
                    ptr::null(),
                    cf_strings.as_ptr(),
                    cf_strings.len() as isize,
                    &raw const kCFTypeArrayCallBacks,
                );
                for cf in cf_strings {
                    CFRelease(cf);
                }
                if arr.is_null() {
                    return None;
                }

                let boxed = Box::into_raw(Box::new(CallbackBox { on_change }));
                let mut ctx = FSEventStreamContext {
                    version: 0,
                    info: boxed.cast(),
                    retain: None,
                    release: Some(release_ctx),
                    copy_description: None,
                };

                let stream = FSEventStreamCreate(
                    ptr::null(),
                    fs_callback,
                    &mut ctx,
                    arr,
                    K_FSEVENT_STREAM_EVENT_ID_SINCE_NOW,
                    0.5,
                    K_FSEVENT_STREAM_CREATE_FLAG_NO_DEFER
                        | K_FSEVENT_STREAM_CREATE_FLAG_FILE_EVENTS,
                );
                CFRelease(arr);
                if stream.is_null() {
                    release_ctx(boxed.cast());
                    return None;
                }

                let label = c"io.github.Chin-Jing1998.context-lens.fs";
                let queue = dispatch_queue_create(label.as_ptr(), ptr::null());
                if queue.is_null() {
                    FSEventStreamRelease(stream);
                    return None;
                }

                FSEventStreamSetDispatchQueue(stream, queue);
                if FSEventStreamStart(stream) == 0 {
                    FSEventStreamInvalidate(stream);
                    FSEventStreamRelease(stream);
                    dispatch_release(queue);
                    return None;
                }

                Some(Self { stream, queue })
            }
        }
    }

    impl Drop for MacWatcher {
        fn drop(&mut self) {
            unsafe {
                FSEventStreamStop(self.stream);
                FSEventStreamInvalidate(self.stream);
                FSEventStreamRelease(self.stream);
                dispatch_release(self.queue);
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod fallback {
    use std::collections::HashMap;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};
    use tokio::task::AbortHandle;

    fn snapshot_mtimes(roots: &[PathBuf]) -> HashMap<PathBuf, (u64, u128)> {
        let mut out = HashMap::new();
        for root in roots {
            if let Ok(meta) = fs::metadata(root) {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                out.insert(root.clone(), (meta.len(), mtime));
            }
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten().take(128) {
                    if let Ok(meta) = entry.metadata() {
                        let mtime = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_millis())
                            .unwrap_or(0);
                        out.insert(entry.path(), (meta.len(), mtime));
                    }
                }
            }
        }
        out
    }

    pub fn spawn_poll_watcher(
        roots: Vec<PathBuf>,
        on_change: Arc<dyn Fn(&'static str) + Send + Sync>,
    ) -> AbortHandle {
        tokio::spawn(async move {
            let mut prev = snapshot_mtimes(&roots);
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            loop {
                interval.tick().await;
                let roots_clone = roots.clone();
                if let Ok(next) =
                    tokio::task::spawn_blocking(move || snapshot_mtimes(&roots_clone)).await
                    && next != prev
                {
                    prev = next;
                    (on_change)("fs");
                }
            }
        })
        .abort_handle()
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::macos::is_relevant_event_path;

    #[test]
    fn ignores_sqlite_shm_locks_and_self_written_caches() {
        assert!(!is_relevant_event_path(
            "/Users/me/.gemini/antigravity/conversations/abc.db-shm"
        ));
        assert!(!is_relevant_event_path(
            "/Users/me/.context-lens/desktop.lock"
        ));
        assert!(!is_relevant_event_path(
            "/Users/me/.context-lens/cost-history.json"
        ));
        assert!(!is_relevant_event_path(
            "/Users/me/.context-lens/prices.json.tmp"
        ));
        assert!(is_relevant_event_path(
            "/Users/me/.gemini/antigravity/conversations/abc.db-wal"
        ));
        assert!(is_relevant_event_path(
            "/Users/me/.claude/projects/demo/session.jsonl"
        ));
        assert!(is_relevant_event_path(
            "/Users/me/.claude/plugins/context-lens/config.json"
        ));
    }
}
