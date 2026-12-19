use anyhow::Result;
use objc2::msg_send;
use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
use objc2_foundation::NSString;
use std::cell::RefCell;
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr;

pub const ACTIVATE_NOTIFICATION: &str = "io.github.Chin-Jing1998.context-lens.activate";

/// Exclusive non-blocking advisory lock (`flock`) guaranteeing only one macOS desktop
/// instance runs per Context Lens home directory.
pub struct SingleInstanceLock {
    _file: File,
}

impl SingleInstanceLock {
    /// Attempts to acquire `lock_path`. Returns `Ok(None)` when another live instance already
    /// owns the lock.
    pub fn try_acquire(lock_path: &Path) -> Result<Option<Self>> {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                || err.raw_os_error() == Some(libc::EAGAIN)
            {
                return Ok(None);
            }
            return Err(err.into());
        }
        let _ = file.set_len(0);
        let _ = writeln!(file, "{}", std::process::id());
        let _ = file.flush();
        Ok(Some(Self { _file: file }))
    }
}

/// Posts a distributed notification asking the running primary instance to surface its UI.
pub fn post_activate_notification() {
    let Some(cls) = AnyClass::get(c"NSDistributedNotificationCenter") else {
        return;
    };
    let name = NSString::from_str(ACTIVATE_NOTIFICATION);
    unsafe {
        let center: *mut AnyObject = msg_send![cls, defaultCenter];
        if center.is_null() {
            return;
        }
        let null_obj: *const AnyObject = ptr::null();
        let _: () = msg_send![
            center,
            postNotificationName: &*name,
            object: null_obj,
            userInfo: null_obj,
            deliverImmediately: Bool::YES
        ];
    }
}

pub fn register_activate_observer(observer: &AnyObject, selector: Sel) {
    let Some(cls) = AnyClass::get(c"NSDistributedNotificationCenter") else {
        return;
    };
    let name = NSString::from_str(ACTIVATE_NOTIFICATION);
    unsafe {
        let center: *mut AnyObject = msg_send![cls, defaultCenter];
        if center.is_null() {
            return;
        }
        let null_obj: *const AnyObject = ptr::null();
        let _: () = msg_send![
            center,
            addObserver: observer,
            selector: selector,
            name: &*name,
            object: null_obj
        ];
    }
}

pub fn unregister_activate_observer(observer: &AnyObject) {
    let Some(cls) = AnyClass::get(c"NSDistributedNotificationCenter") else {
        return;
    };
    unsafe {
        let center: *mut AnyObject = msg_send![cls, defaultCenter];
        if center.is_null() {
            return;
        }
        let _: () = msg_send![center, removeObserver: observer];
    }
}

// =========================================================================
// Carbon Global HotKey (Option + Shift + L)
// =========================================================================

type OSStatus = i32;
type EventTargetRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHotKeyRef = *mut c_void;
type EventHandlerCallRef = *mut c_void;
type EventRef = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const HOTKEY_SIGNATURE: u32 = u32::from_be_bytes(*b"CLNS");
const HOTKEY_ID: u32 = 1;
const K_VK_ANSI_L: u32 = 0x25;
const OPTION_SHIFT_MODIFIERS: u32 = (1 << 11) | (1 << 9); // optionKey | shiftKey

type HotKeyCallback = extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn InstallEventHandler(
        target: EventTargetRef,
        handler: HotKeyCallback,
        num_types: u32,
        list: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut EventHandlerRef,
    ) -> OSStatus;
    fn RemoveEventHandler(handler_ref: EventHandlerRef) -> OSStatus;
    fn RegisterEventHotKey(
        hot_key_code: u32,
        hot_key_modifiers: u32,
        hot_key_id: EventHotKeyID,
        target: EventTargetRef,
        options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> OSStatus;
    fn UnregisterEventHotKey(hot_key_ref: EventHotKeyRef) -> OSStatus;
}

thread_local! {
    static HOTKEY_CALLBACK: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

extern "C" fn carbon_hotkey_trampoline(
    _next_handler: EventHandlerCallRef,
    _event: EventRef,
    _user_data: *mut c_void,
) -> OSStatus {
    HOTKEY_CALLBACK.with(|slot| {
        if let Ok(guard) = slot.try_borrow()
            && let Some(ref cb) = *guard
        {
            cb();
        }
    });
    0 // noErr
}

/// Manages a system-wide `Option+Shift+L` Carbon hotkey on the main run loop.
pub struct GlobalHotKey {
    handler_ref: EventHandlerRef,
    hotkey_ref: EventHotKeyRef,
}

impl GlobalHotKey {
    pub fn register(callback: impl Fn() + 'static) -> Option<Self> {
        let target = unsafe { GetApplicationEventTarget() };
        if target.is_null() {
            return None;
        }
        HOTKEY_CALLBACK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(callback));
        });

        let spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOT_KEY_PRESSED,
        };
        let mut handler_ref: EventHandlerRef = ptr::null_mut();
        let install_rc = unsafe {
            InstallEventHandler(
                target,
                carbon_hotkey_trampoline,
                1,
                &spec,
                ptr::null_mut(),
                &mut handler_ref,
            )
        };
        if install_rc != 0 || handler_ref.is_null() {
            HOTKEY_CALLBACK.with(|slot| {
                *slot.borrow_mut() = None;
            });
            return None;
        }

        let hk_id = EventHotKeyID {
            signature: HOTKEY_SIGNATURE,
            id: HOTKEY_ID,
        };
        let mut hotkey_ref: EventHotKeyRef = ptr::null_mut();
        let reg_rc = unsafe {
            RegisterEventHotKey(
                K_VK_ANSI_L,
                OPTION_SHIFT_MODIFIERS,
                hk_id,
                target,
                0,
                &mut hotkey_ref,
            )
        };
        if reg_rc != 0 || hotkey_ref.is_null() {
            unsafe {
                let _ = RemoveEventHandler(handler_ref);
            }
            HOTKEY_CALLBACK.with(|slot| {
                *slot.borrow_mut() = None;
            });
            return None;
        }

        Some(Self {
            handler_ref,
            hotkey_ref,
        })
    }
}

impl Drop for GlobalHotKey {
    fn drop(&mut self) {
        unsafe {
            if !self.hotkey_ref.is_null() {
                let _ = UnregisterEventHotKey(self.hotkey_ref);
                self.hotkey_ref = ptr::null_mut();
            }
            if !self.handler_ref.is_null() {
                let _ = RemoveEventHandler(self.handler_ref);
                self.handler_ref = ptr::null_mut();
            }
        }
        HOTKEY_CALLBACK.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}
