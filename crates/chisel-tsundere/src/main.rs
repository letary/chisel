//! The `chisel` binary with the bytecode back end: chisel-cli's protocol, a bundle's bytecode file
//! made by tsundere's compiler, its declared types checked by the engine's rules, and its
//! `comptime` calls evaluated by the engine (lib.rs).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::Ordering;

/// The system's allocator, counting what it holds (`chisel_tsundere::comptime::ALLOCATED`): what
/// the memory limit of a compile-time evaluation reads beside the engine's heap.
struct Counting;

// SAFETY: the system's allocator, and a count beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            chisel_tsundere::comptime::ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) };
        chisel_tsundere::comptime::ALLOCATED.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            chisel_tsundere::comptime::ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        }
        p
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, layout, size) };
        if !q.is_null() {
            chisel_tsundere::comptime::ALLOCATED.fetch_add(size, Ordering::Relaxed);
            chisel_tsundere::comptime::ALLOCATED.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        q
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn main() {
    chisel_cli::run(Some(chisel_tsundere::BACK_END))
}
