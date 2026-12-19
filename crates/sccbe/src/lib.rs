//! SCC Broadcast Engine (Rust): the app. Port of the Python `sccbe/`
//! package; the binary (main.rs) is SCCBroadcastEngine.py.

pub mod app;
pub mod backup;
pub mod child;
pub mod companion;
pub mod config;
pub mod eyedrop;
pub mod gui;
pub mod log;
pub mod migrate;
pub mod net;
pub mod network;
pub mod parts;
pub mod perfmon;
pub mod registry;
pub mod ros;
pub mod rosnet;
pub mod teams;
pub mod updater;
pub mod version;
