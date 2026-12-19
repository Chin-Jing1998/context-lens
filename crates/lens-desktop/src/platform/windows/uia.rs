use crate::identity::antigravity_session_id;
use std::collections::{HashSet, VecDeque};
use std::time::Instant;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern,
    UIA_ButtonControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_ListItemControlTypeId, UIA_TextControlTypeId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
};
use windows::core::{Interface, PWSTR};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowsForeground {
    pub pid: u32,
    pub name: String,
    pub title: String,
    pub visible_id: Option<String>,
}

fn process_name(pid: u32) -> String {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            windows::Win32::System::Threading::PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if ok.is_err() || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&full)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned()
    }
}

/// Bounded COM IUIAutomation scan for Antigravity desktop conversation URL
/// (200 visited nodes, 350ms wall-clock budget, verifies HWND still foreground).
pub fn read_antigravity_document_id(hwnd: HWND) -> Option<String> {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = (|| -> Option<String> {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let walker = automation.ControlViewWalker().ok()?;
            let root = automation.ElementFromHandle(hwnd).ok()?;

            let mut queue: VecDeque<IUIAutomationElement> = VecDeque::new();
            queue.push_back(root);
            let mut ids: HashSet<String> = HashSet::new();
            let started = Instant::now();
            let mut visits = 0usize;

            while let Some(item) = queue.pop_front() {
                visits += 1;
                if visits > 200 || started.elapsed().as_millis() > 350 {
                    return None;
                }
                let Ok(ctrl_type) = item.CurrentControlType() else {
                    continue;
                };
                if ctrl_type == UIA_DocumentControlTypeId {
                    if let Ok(pat_unk) = item.GetCurrentPattern(UIA_ValuePatternId)
                        && let Ok(val_pat) = pat_unk.cast::<IUIAutomationValuePattern>()
                        && let Ok(bstr) = val_pat.CurrentValue()
                        && let Some(id) = antigravity_session_id(&bstr.to_string())
                    {
                        ids.insert(id);
                    }
                    if ids.len() > 1 {
                        return None;
                    }
                    continue;
                }
                if ctrl_type == UIA_EditControlTypeId
                    || ctrl_type == UIA_TextControlTypeId
                    || ctrl_type == UIA_ButtonControlTypeId
                    || ctrl_type == UIA_ListItemControlTypeId
                {
                    continue;
                }
                if let Ok(mut child) = walker.GetFirstChildElement(&item) {
                    loop {
                        if queue.len() > 200 || started.elapsed().as_millis() > 350 {
                            return None;
                        }
                        queue.push_back(child.clone());
                        match walker.GetNextSiblingElement(&child) {
                            Ok(next) => child = next,
                            Err(_) => break,
                        }
                    }
                }
            }

            if ids.len() == 1 && GetForegroundWindow() == hwnd {
                ids.into_iter().next()
            } else {
                None
            }
        })();
        if com_ok {
            CoUninitialize();
        }
        result
    }
}

pub fn read_foreground_window() -> WindowsForeground {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return WindowsForeground::default();
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return WindowsForeground::default();
        }
        let mut title_buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut title_buf);
        let title = if len > 0 {
            String::from_utf16_lossy(&title_buf[..len as usize])
        } else {
            String::new()
        };
        let name = process_name(pid);
        let visible_id = if name.eq_ignore_ascii_case("Antigravity") {
            read_antigravity_document_id(hwnd)
        } else {
            None
        };
        WindowsForeground {
            pid,
            name,
            title,
            visible_id,
        }
    }
}
