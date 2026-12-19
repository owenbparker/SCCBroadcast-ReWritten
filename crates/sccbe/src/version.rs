//! Port of sccbe/version.py: the app version. "dev" when built from source;
//! the Windows build sets SCCBE_VERSION (v3.0.N, see
//! .github/workflows/release-windows.yml).

pub const VERSION: &str = scc_core::VERSION;
