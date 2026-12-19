use crate::identity::{AxErrorKind, AxNodeReader, AxValue, FrontmostSession, navigation_session};
use std::ffi::{c_char, c_void};
use std::ptr;
use std::time::Instant;

pub type CFTypeRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFURLRef = *const c_void;
pub type AXUIElementRef = *const c_void;
pub type CFIndex = isize;
pub type CFTypeID = usize;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

const K_AX_ERROR_SUCCESS: i32 = 0;
const K_AX_ERROR_API_DISABLED: i32 = -25211;
const K_AX_ERROR_NO_VALUE: i32 = -25212;
const K_AX_ERROR_ATTRIBUTE_UNSUPPORTED: i32 = -25205;
const K_AX_ERROR_CANNOT_COMPLETE: i32 = -25204;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout_in_seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementGetTypeID() -> CFTypeID;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFEqual(cf1: CFTypeRef, cf2: CFTypeRef) -> u8;
    fn CFBooleanGetTypeID() -> CFTypeID;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        num_bytes: CFIndex,
        encoding: u32,
        is_external_representation: u8,
    ) -> CFStringRef;
    fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: u32,
    ) -> u8;
    fn CFURLGetTypeID() -> CFTypeID;
    fn CFURLGetString(an_url: CFURLRef) -> CFStringRef;
    fn CFArrayGetTypeID() -> CFTypeID;
    fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    static kCFBooleanTrue: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
}

pub struct OwnedCf(CFTypeRef);

impl OwnedCf {
    /// # Safety
    /// `ptr` must be a non-null owned CFTypeRef (+1 retain count).
    pub unsafe fn from_owned(ptr: CFTypeRef) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    /// # Safety
    /// `ptr` must be a valid borrowed CFTypeRef.
    pub unsafe fn retain_borrowed(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            return None;
        }
        unsafe { CFRetain(ptr) };
        Some(Self(ptr))
    }

    pub fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Clone for OwnedCf {
    fn clone(&self) -> Self {
        unsafe { CFRetain(self.0) };
        Self(self.0)
    }
}

impl PartialEq for OwnedCf {
    fn eq(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.0, other.0) != 0 }
    }
}

impl Eq for OwnedCf {}

impl Drop for OwnedCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

pub fn cf_string(s: &str) -> Option<OwnedCf> {
    let raw = unsafe {
        CFStringCreateWithBytes(
            ptr::null(),
            s.as_ptr(),
            s.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
            0,
        )
    };
    unsafe { OwnedCf::from_owned(raw) }
}

pub(crate) fn cf_string_to_rust(cf: CFStringRef) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    unsafe {
        let len = CFStringGetLength(cf);
        let max_bytes = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
        if max_bytes <= 0 || max_bytes > 1024 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; max_bytes as usize];
        if CFStringGetCString(
            cf,
            buf.as_mut_ptr().cast::<c_char>(),
            max_bytes,
            K_CF_STRING_ENCODING_UTF8,
        ) == 0
        {
            return None;
        }
        let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8(buf[..nul].to_vec()).ok()
    }
}

pub fn is_process_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

pub fn prompt_accessibility_trust() -> bool {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt as CFTypeRef];
        let vals = [kCFBooleanTrue];
        let dict = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        if dict.is_null() {
            return AXIsProcessTrusted();
        }
        let trusted = AXIsProcessTrustedWithOptions(dict);
        CFRelease(dict);
        trusted
    }
}

pub fn set_manual_accessibility(pid: i32) -> i32 {
    unsafe {
        let target = AXUIElementCreateApplication(pid);
        if target.is_null() {
            return K_AX_ERROR_CANNOT_COMPLETE;
        }
        AXUIElementSetMessagingTimeout(target, 0.15);
        let err = match cf_string("AXManualAccessibility") {
            Some(attr) => AXUIElementSetAttributeValue(target, attr.as_ptr(), kCFBooleanTrue),
            None => K_AX_ERROR_CANNOT_COMPLETE,
        };
        CFRelease(target);
        err
    }
}

fn map_ax_error(code: i32) -> AxErrorKind {
    match code {
        K_AX_ERROR_SUCCESS => AxErrorKind::Success,
        K_AX_ERROR_NO_VALUE => AxErrorKind::NoValue,
        K_AX_ERROR_ATTRIBUTE_UNSUPPORTED => AxErrorKind::AttributeUnsupported,
        K_AX_ERROR_API_DISABLED => AxErrorKind::ApiDisabled,
        K_AX_ERROR_CANNOT_COMPLETE => AxErrorKind::CannotComplete,
        _ => AxErrorKind::Other,
    }
}

fn convert_cf_value(owned: OwnedCf) -> Option<AxValue<OwnedCf>> {
    unsafe {
        let ptr = owned.as_ptr();
        let tid = CFGetTypeID(ptr);
        if tid == CFStringGetTypeID() {
            return cf_string_to_rust(ptr).map(AxValue::String);
        }
        if tid == CFURLGetTypeID() {
            let s = CFURLGetString(ptr);
            return cf_string_to_rust(s).map(AxValue::Url);
        }
        if tid == CFBooleanGetTypeID() {
            return Some(AxValue::Bool(CFBooleanGetValue(ptr) != 0));
        }
        if tid == AXUIElementGetTypeID() {
            return Some(AxValue::Element(owned));
        }
        if tid == CFArrayGetTypeID() {
            let count = CFArrayGetCount(ptr);
            let ax_tid = AXUIElementGetTypeID();
            let mut items = Vec::with_capacity(count.clamp(0, 128) as usize);
            for i in 0..count {
                let item = CFArrayGetValueAtIndex(ptr, i);
                if !item.is_null()
                    && CFGetTypeID(item) == ax_tid
                    && let Some(retained) = OwnedCf::retain_borrowed(item)
                {
                    items.push(retained);
                }
            }
            return Some(AxValue::Elements(items));
        }
        None
    }
}

struct LiveAxReader<F, M>
where
    F: FnMut() -> Option<i32>,
    M: FnMut(),
{
    started: Instant,
    foreground_fn: F,
    manual_ax_fn: M,
}

impl<F, M> AxNodeReader for LiveAxReader<F, M>
where
    F: FnMut() -> Option<i32>,
    M: FnMut(),
{
    type Element = OwnedCf;

    fn read(
        &mut self,
        element: &Self::Element,
        attr: &str,
    ) -> (AxErrorKind, Option<AxValue<Self::Element>>) {
        let Some(cf_attr) = cf_string(attr) else {
            return (AxErrorKind::Other, None);
        };
        let mut out: CFTypeRef = ptr::null();
        let code =
            unsafe { AXUIElementCopyAttributeValue(element.as_ptr(), cf_attr.as_ptr(), &mut out) };
        let kind = map_ax_error(code);
        if kind != AxErrorKind::Success || out.is_null() {
            return (kind, None);
        }
        let val = unsafe { OwnedCf::from_owned(out) }.and_then(convert_cf_value);
        (kind, val)
    }

    fn foreground_pid(&mut self) -> Option<i32> {
        (self.foreground_fn)()
    }

    fn now(&mut self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    fn enable_manual_accessibility(&mut self) {
        (self.manual_ax_fn)();
    }
}

pub fn frontmost_session<F, M>(
    pid: i32,
    bundle: &str,
    app_name: &str,
    client: Option<&str>,
    foreground_fn: F,
    manual_ax_fn: M,
) -> FrontmostSession
where
    F: FnMut() -> Option<i32>,
    M: FnMut(),
{
    if bundle == "com.stablyai.orca" || !is_process_trusted() {
        return FrontmostSession::default();
    }
    let root_raw = unsafe { AXUIElementCreateApplication(pid) };
    let Some(root) = (unsafe { OwnedCf::from_owned(root_raw) }) else {
        return FrontmostSession::default();
    };
    unsafe { AXUIElementSetMessagingTimeout(root.as_ptr(), 0.03) };
    let mut reader = LiveAxReader {
        started: Instant::now(),
        foreground_fn,
        manual_ax_fn,
    };
    navigation_session(&root, pid, client, app_name, &mut reader)
}
