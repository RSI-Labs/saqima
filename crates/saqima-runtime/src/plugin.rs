//! Runtime loading and validation for the stable plugin ABI.
//!
//! A plugin is a shared library exporting [`PLUGIN_DESCRIPTOR_SYMBOL`]. The
//! loader validates its version, labels, capabilities and exports before
//! resolving entry points or calling `init`.

use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};

use saqima_abi::plugin::{
    PluginAbiError, PluginDescriptor, SaqPluginDescriptorV1, SaqPluginHostV1, PLUGIN_ABI_VERSION,
    PLUGIN_DESCRIPTOR_SYMBOL,
};
use thiserror::Error;

use crate::CapabilitySet;

/// Host identity and capability grants passed to a plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginHost {
    pub name: String,
    pub capabilities: CapabilitySet,
}

impl PluginHost {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            capabilities: CapabilitySet::new(),
        }
    }

    pub fn with_capability(mut self, capability: impl Into<String>) -> Self {
        self.capabilities.grant(capability);
        self
    }
}

#[derive(Debug, Error)]
pub enum PluginLoadError {
    #[error("failed to open plugin `{path}`: {message}")]
    Open { path: String, message: String },
    #[error("plugin `{path}` is missing symbol `{symbol}`")]
    MissingSymbol { path: String, symbol: String },
    #[error("plugin `{path}` descriptor is invalid: {source}")]
    Abi {
        path: String,
        #[source]
        source: PluginAbiError,
    },
    #[error("plugin `{path}` has no init function")]
    MissingInit { path: String },
    #[error("plugin `{path}` init failed with status {status}")]
    InitFailed { path: String, status: i32 },
    #[error("plugin loading is not supported on this platform")]
    UnsupportedPlatform,
}

/// A validated, initialized plugin kept alive until `shutdown`/drop.
pub struct LoadedPlugin {
    path: PathBuf,
    handle: *mut c_void,
    descriptor: PluginDescriptor,
    exports: BTreeMap<String, *mut c_void>,
    shutdown: Option<unsafe extern "C" fn()>,
    shutdown_called: bool,
}

impl std::fmt::Debug for LoadedPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedPlugin")
            .field("path", &self.path)
            .field("descriptor", &self.descriptor)
            .field("shutdown_called", &self.shutdown_called)
            .finish_non_exhaustive()
    }
}

impl LoadedPlugin {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    pub fn export(&self, name: &str) -> Option<*mut c_void> {
        self.exports.get(name).copied()
    }

    pub fn export_names(&self) -> impl Iterator<Item = &str> {
        self.exports.keys().map(String::as_str)
    }

    pub fn is_shutdown(&self) -> bool {
        self.shutdown_called
    }

    /// Call the plugin's shutdown hook once. The library stays loaded so
    /// callers can still inspect exports and state until drop.
    pub fn shutdown(&mut self) {
        if self.shutdown_called {
            return;
        }
        if let Some(shutdown) = self.shutdown {
            // SAFETY: the pointer came from the validated descriptor and is
            // still valid while the library is loaded.
            unsafe { shutdown() };
        }
        self.shutdown_called = true;
    }
}

impl Drop for LoadedPlugin {
    fn drop(&mut self) {
        self.shutdown();
        // SAFETY: the handle came from dlopen and is closed exactly once.
        unsafe {
            dl::dlclose(self.handle);
        }
    }
}

#[cfg(unix)]
pub fn load_plugin(
    path: impl AsRef<Path>,
    host: &PluginHost,
) -> Result<LoadedPlugin, PluginLoadError> {
    use std::os::unix::ffi::OsStrExt;

    let path = path.as_ref();
    let display = path.display().to_string();
    let path_c = CString::new(path.as_os_str().as_bytes()).map_err(|_| PluginLoadError::Open {
        path: display.clone(),
        message: "path contains a NUL byte".to_string(),
    })?;
    // SAFETY: `path_c` is a valid NUL-terminated path.
    let handle = unsafe { dl::dlopen(path_c.as_ptr(), dl::RTLD_NOW | dl::RTLD_LOCAL) };
    if handle.is_null() {
        return Err(PluginLoadError::Open {
            path: display,
            message: dl::last_error(),
        });
    }

    let descriptor_symbol =
        CString::new(PLUGIN_DESCRIPTOR_SYMBOL).expect("static symbol has no NUL");
    // SAFETY: handle is a live library handle.
    let descriptor_ptr = unsafe { dl::dlsym(handle, descriptor_symbol.as_ptr()) };
    if descriptor_ptr.is_null() {
        // SAFETY: handle is live.
        unsafe { dl::dlclose(handle) };
        return Err(PluginLoadError::MissingSymbol {
            path: display,
            symbol: PLUGIN_DESCRIPTOR_SYMBOL.to_string(),
        });
    }
    let raw = descriptor_ptr.cast::<SaqPluginDescriptorV1>();
    // SAFETY: the descriptor symbol convention requires a live v1 descriptor.
    let descriptor = match unsafe { PluginDescriptor::from_raw(raw) } {
        Ok(descriptor) => descriptor,
        Err(source) => {
            // SAFETY: handle is live.
            unsafe { dl::dlclose(handle) };
            return Err(PluginLoadError::Abi {
                path: display,
                source,
            });
        }
    };
    let host_capabilities = host.capabilities.iter().cloned().collect::<Vec<_>>();
    if let Err(source) = descriptor.validate(&host_capabilities) {
        // SAFETY: handle is live.
        unsafe { dl::dlclose(handle) };
        return Err(PluginLoadError::Abi {
            path: display,
            source,
        });
    }

    let mut exports = BTreeMap::new();
    for export in &descriptor.exports {
        let symbol = CString::new(export.symbol.clone()).map_err(|_| PluginLoadError::Abi {
            path: display.clone(),
            source: PluginAbiError::InvalidExport {
                export: export.name.clone(),
                reason: "symbol contains a NUL byte".to_string(),
            },
        })?;
        // SAFETY: handle is live and the symbol string is NUL-terminated.
        let address = unsafe { dl::dlsym(handle, symbol.as_ptr()) };
        if address.is_null() {
            // SAFETY: handle is live.
            unsafe { dl::dlclose(handle) };
            return Err(PluginLoadError::MissingSymbol {
                path: display,
                symbol: export.symbol.clone(),
            });
        }
        exports.insert(export.name.clone(), address);
    }

    // SAFETY: raw points to the validated descriptor while the library is loaded.
    let raw_ref = unsafe { &*raw };
    let init = match raw_ref.init {
        Some(init) => init,
        None => {
            // SAFETY: handle is live.
            unsafe { dl::dlclose(handle) };
            return Err(PluginLoadError::MissingInit { path: display });
        }
    };
    let shutdown = raw_ref.shutdown;

    let (host_value, _host_name, _capability_strings, _capability_ptrs) = build_host(host);
    // SAFETY: the host value and its backing strings live until after init returns.
    let status = unsafe { init(&host_value) };
    if status != 0 {
        if let Some(shutdown) = shutdown {
            // SAFETY: the descriptor's shutdown hook is valid while loaded.
            unsafe { shutdown() };
        }
        // SAFETY: handle is live.
        unsafe { dl::dlclose(handle) };
        return Err(PluginLoadError::InitFailed {
            path: display,
            status,
        });
    }

    Ok(LoadedPlugin {
        path: path.to_path_buf(),
        handle,
        descriptor,
        exports,
        shutdown,
        shutdown_called: false,
    })
}

#[cfg(not(unix))]
pub fn load_plugin(
    _path: impl AsRef<Path>,
    _host: &PluginHost,
) -> Result<LoadedPlugin, PluginLoadError> {
    Err(PluginLoadError::UnsupportedPlatform)
}

#[cfg(unix)]
fn build_host(host: &PluginHost) -> (SaqPluginHostV1, CString, Vec<CString>, Vec<*const c_char>) {
    let host_name = CString::new(host.name.clone()).unwrap_or_default();
    let capability_strings: Vec<CString> = host
        .capabilities
        .iter()
        .map(|capability| CString::new(capability.as_str()).unwrap_or_default())
        .collect();
    let capability_ptrs: Vec<*const c_char> = capability_strings
        .iter()
        .map(|capability| capability.as_ptr())
        .collect();
    let capabilities = if capability_ptrs.is_empty() {
        std::ptr::null()
    } else {
        capability_ptrs.as_ptr()
    };
    (
        SaqPluginHostV1 {
            abi_version: PLUGIN_ABI_VERSION,
            host_name: host_name.as_ptr(),
            capabilities,
            capability_count: capability_ptrs.len(),
        },
        host_name,
        capability_strings,
        capability_ptrs,
    )
}

#[cfg(unix)]
mod dl {
    use std::ffi::{c_char, c_int, c_void, CStr};

    #[cfg_attr(target_os = "linux", link(name = "dl"))]
    extern "C" {
        #[link_name = "dlopen"]
        fn dlopen_raw(filename: *const c_char, flags: c_int) -> *mut c_void;
        #[link_name = "dlsym"]
        fn dlsym_raw(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        #[link_name = "dlclose"]
        fn dlclose_raw(handle: *mut c_void) -> c_int;
        #[link_name = "dlerror"]
        fn dlerror_raw() -> *mut c_char;
    }

    pub const RTLD_NOW: c_int = 2;
    #[cfg(target_os = "macos")]
    pub const RTLD_LOCAL: c_int = 0x4;
    #[cfg(not(target_os = "macos"))]
    pub const RTLD_LOCAL: c_int = 0;

    pub unsafe fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void {
        unsafe { dlopen_raw(filename, flags) }
    }

    pub unsafe fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void {
        // Clear a stale loader error before the lookup.
        let _ = dlerror_raw();
        unsafe { dlsym_raw(handle, symbol) }
    }

    pub unsafe fn dlclose(handle: *mut c_void) -> c_int {
        unsafe { dlclose_raw(handle) }
    }

    pub fn last_error() -> String {
        // SAFETY: dlerror returns either null or a NUL-terminated string owned
        // by the loader for the calling thread.
        unsafe {
            let error = dlerror_raw();
            if error.is_null() {
                "unknown dynamic loader error".to_string()
            } else {
                CStr::from_ptr(error).to_string_lossy().into_owned()
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    fn plugin_source() -> String {
        r#"
        #include <stdint.h>
        #include <stddef.h>

        #ifndef PLUGIN_ABI
        #define PLUGIN_ABI 1
        #endif
        #ifndef INIT_STATUS
        #define INIT_STATUS 0
        #endif
        #ifndef EXPORT_SYMBOL
        #define EXPORT_SYMBOL "plugin_add"
        #endif

        typedef struct SaqPluginHostV1 {
            uint32_t abi_version;
            const char *host_name;
            const char **capabilities;
            size_t capability_count;
        } SaqPluginHostV1;

        typedef struct SaqPluginExportV1 {
            const char *name;
            const char *symbol;
            uint32_t abi_version;
            uint32_t reserved;
        } SaqPluginExportV1;

        typedef struct SaqPluginDescriptorV1 {
            uint64_t magic;
            uint32_t struct_size;
            uint32_t abi_version;
            const char *name;
            const char *version;
            const char **capabilities;
            size_t capability_count;
            const SaqPluginExportV1 *exports;
            size_t export_count;
            int (*init)(const SaqPluginHostV1 *);
            void (*shutdown)(void);
        } SaqPluginDescriptorV1;

        static int initialized = 0;
        static int stopped = 0;

        int32_t plugin_add(int32_t a, int32_t b) { return a + b; }
        int32_t plugin_state(void) {
            return initialized ? (stopped ? 2 : 1) : 0;
        }
        static int plugin_init(const SaqPluginHostV1 *host) {
            if (!host || host->abi_version != 1) return -1;
            initialized = 1;
            return INIT_STATUS;
        }
        static void plugin_shutdown(void) { stopped = 1; }

        static const char *caps[] = {"network"};
        static const SaqPluginExportV1 exports[] = {
            {"add", EXPORT_SYMBOL, PLUGIN_ABI, 0},
            {"state", "plugin_state", PLUGIN_ABI, 0},
        };

        __attribute__((visibility("default")))
        const SaqPluginDescriptorV1 saq_plugin_descriptor = {
            0x53415149504C5547ULL,
            sizeof(SaqPluginDescriptorV1),
            PLUGIN_ABI,
            "demo.plugin",
            "1.0.0",
            caps,
            1,
            exports,
            2,
            plugin_init,
            plugin_shutdown,
        };
        "#
        .to_string()
    }

    fn compile_plugin(dir: &Path, name: &str, source: &str, defines: &[&str]) -> PathBuf {
        let source_path = dir.join(format!("{name}.c"));
        std::fs::write(&source_path, source).unwrap();
        let extension = if cfg!(target_os = "macos") {
            "dylib"
        } else {
            "so"
        };
        let library = dir.join(format!("lib{name}.{extension}"));
        let mut command = Command::new("clang");
        command
            .arg("-shared")
            .arg("-fPIC")
            .arg("-o")
            .arg(&library)
            .arg(&source_path);
        for define in defines {
            command.arg(format!("-D{define}"));
        }
        let output = command.output().expect("run clang");
        assert!(
            output.status.success(),
            "clang failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        library
    }

    fn host() -> PluginHost {
        PluginHost::new("test-host").with_capability("network")
    }

    #[test]
    fn loads_validates_and_calls_a_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let library = compile_plugin(dir.path(), "good", &plugin_source(), &[]);
        let mut plugin = load_plugin(&library, &host()).unwrap();
        assert_eq!(plugin.descriptor().name, "demo.plugin");
        assert_eq!(plugin.descriptor().version, "1.0.0");
        assert_eq!(plugin.descriptor().capabilities, ["network"]);
        assert_eq!(plugin.export_names().collect::<Vec<_>>(), ["add", "state"]);

        let add: unsafe extern "C" fn(i32, i32) -> i32 =
            unsafe { std::mem::transmute(plugin.export("add").expect("add export")) };
        let state: unsafe extern "C" fn() -> i32 =
            unsafe { std::mem::transmute(plugin.export("state").expect("state export")) };
        assert_eq!(unsafe { add(40, 2) }, 42);
        assert_eq!(unsafe { state() }, 1);
        plugin.shutdown();
        assert!(plugin.is_shutdown());
        assert_eq!(unsafe { state() }, 2);
    }

    #[test]
    fn rejects_missing_capability() {
        let dir = tempfile::tempdir().unwrap();
        let library = compile_plugin(dir.path(), "caps", &plugin_source(), &[]);
        let error = load_plugin(&library, &PluginHost::new("test-host")).unwrap_err();
        assert!(
            matches!(error, PluginLoadError::Abi { source: PluginAbiError::MissingCapability(ref capability), .. } if capability == "network"),
            "{error}"
        );
    }

    #[test]
    fn rejects_wrong_abi_missing_export_and_failing_init() {
        let dir = tempfile::tempdir().unwrap();

        let wrong_abi =
            compile_plugin(dir.path(), "wrong_abi", &plugin_source(), &["PLUGIN_ABI=2"]);
        let error = load_plugin(&wrong_abi, &host()).unwrap_err();
        assert!(
            matches!(
                error,
                PluginLoadError::Abi {
                    source: PluginAbiError::UnsupportedAbiVersion { found: 2, .. },
                    ..
                }
            ),
            "{error}"
        );

        let missing_export = compile_plugin(
            dir.path(),
            "missing_export",
            &plugin_source(),
            &["EXPORT_SYMBOL=\"missing_symbol\""],
        );
        let error = load_plugin(&missing_export, &host()).unwrap_err();
        assert!(
            matches!(error, PluginLoadError::MissingSymbol { ref symbol, .. } if symbol == "missing_symbol"),
            "{error}"
        );

        let failing_init = compile_plugin(
            dir.path(),
            "failing_init",
            &plugin_source(),
            &["INIT_STATUS=7"],
        );
        let error = load_plugin(&failing_init, &host()).unwrap_err();
        assert!(
            matches!(error, PluginLoadError::InitFailed { status: 7, .. }),
            "{error}"
        );
    }

    #[test]
    fn rejects_missing_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let library = compile_plugin(
            dir.path(),
            "empty",
            "int plugin_dummy(void) { return 0; }",
            &[],
        );
        let error = load_plugin(&library, &host()).unwrap_err();
        assert!(
            matches!(error, PluginLoadError::MissingSymbol { ref symbol, .. } if symbol == PLUGIN_DESCRIPTOR_SYMBOL),
            "{error}"
        );
    }
}
