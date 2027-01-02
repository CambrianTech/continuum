//! The host OS seam. Each module is one capability whose behaviour differs by OS. Its `mod.rs`
//! holds the contract and the logic once; its `unix.rs` and `windows.rs` hold only the calls that
//! differ, chosen once at the module boundary. Nothing without an OS difference belongs here, and
//! no code outside this crate branches on the OS for these capabilities.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
#![deny(clippy::await_holding_lock, clippy::significant_drop_in_scrutinee)] // clean on 2026-11-08 (#5858 CI); CI's clippy step enforces it

pub mod blocking;
pub mod browser_install;
pub mod capacity_space;
pub mod capture_file;
pub mod commit_charge;
pub mod confine;
pub mod core_handoff;
pub mod core_ipc;
pub mod cow_clone;
pub mod derived_dir;
pub mod durable;
pub mod file_identity;
pub mod file_links;
pub mod held_rename;
pub mod host_kind;
pub mod host_memory;
pub mod launchd;
pub mod media_bridge;
pub mod installing_account;
pub mod local_stream;
pub mod login_shell;
pub mod mapped_region;
pub mod no_window;
pub mod output_handoff;
pub mod open_url;
pub mod own_group;
pub mod own_helper;
pub mod owned_launch;
pub mod page;
pub mod positioned;
pub mod private_file;
pub mod process_class;
pub mod process_end;
pub mod process_exit;
pub mod process_life;
pub mod process_name;
pub mod process_presence;
pub mod process_usage;
pub mod read_pin;
pub mod redirect;
pub mod sandbox;
pub mod install;
pub mod self_exit;
pub mod shutdown_signal;
pub mod stack_sample;
pub mod system_volume;
pub mod teardown;
