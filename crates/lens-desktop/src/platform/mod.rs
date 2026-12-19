#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(windows)]
pub mod windows;

#[cfg(not(any(target_os = "macos", windows)))]
pub mod unsupported;
