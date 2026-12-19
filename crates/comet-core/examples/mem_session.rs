//! Fill SessionStore to the log cap and print process private bytes.
//! cargo run --release -p comet-core --example mem_session

use comet_core::{LogDir, SessionStore};

fn private_mb() -> f64 {
    #[cfg(windows)]
    {
        use std::mem::MaybeUninit;
        #[repr(C)]
        struct ProcessMemoryCounters {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn K32GetProcessMemoryInfo(
                process: isize,
                counters: *mut ProcessMemoryCounters,
                cb: u32,
            ) -> i32;
        }
        unsafe {
            let mut counters = MaybeUninit::<ProcessMemoryCounters>::zeroed().assume_init();
            counters.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
            let ok = K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb);
            if ok == 0 {
                return -1.0;
            }
            counters.pagefile_usage as f64 / (1024.0 * 1024.0)
        }
    }
    #[cfg(not(windows))]
    {
        -1.0
    }
}

fn fill(store: &mut SessionStore, id: &str, lines: usize, payload: &str) {
    for index in 0..lines {
        store.add_line(id, LogDir::Rx, format!("{payload}{index:05}"), payload.len() + 5);
    }
}

fn main() {
    let empty = private_mb();
    let mut store = SessionStore::new();
    let id = store.list()[0].0.clone();
    let after_new = private_mb();

    fill(&mut store, &id, 5000, "RX payload line ");
    let after_short = private_mb();
    let cloned = store.lines(&id);
    let after_clone = private_mb();
    drop(cloned);
    let visible = store.visible_lines(&id);
    let after_visible = private_mb();
    std::hint::black_box(visible);

    store.clear(&id);
    fill(
        &mut store,
        &id,
        5000,
        &"X".repeat(240),
    );
    let after_long = private_mb();

    println!(
        "{{\"empty_mb\":{empty:.2},\"after_new_mb\":{after_new:.2},\"after_5000_short_mb\":{after_short:.2},\"after_clone_mb\":{after_clone:.2},\"after_visible_mb\":{after_visible:.2},\"after_5000_long_mb\":{after_long:.2},\"line_count\":{}}}",
        store.stats(&id).line_count
    );
}
