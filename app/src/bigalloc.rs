//! Global allocator: blocks of 32 MB and up come straight from mmap and go back with munmap.
//! macOS malloc keeps freed large blocks cached and dirty ("Malloc Large (empty)"): after a few RAW
//! decodes (612 MB U16 image + intermediates) that was 0.9–1.8 GB of dead memory in the footprint.
//! Everything smaller goes to the system allocator unchanged.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::c_void;

const BIG: usize = 32 << 20;
const PAGE: usize = 16 << 10;

extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}
const PROT_RW: i32 = 1 | 2;
const MAP_PRIVATE_ANON: i32 = 0x0002 | 0x1000;

pub struct BigMmap;

fn big(l: &Layout) -> bool {
    l.size() >= BIG && l.align() <= PAGE
}

unsafe impl GlobalAlloc for BigMmap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !big(&l) {
            return System.alloc(l);
        }
        let p = mmap(std::ptr::null_mut(), l.size(), PROT_RW, MAP_PRIVATE_ANON, -1, 0);
        if p as isize == -1 {
            std::ptr::null_mut()
        } else {
            p.cast()
        }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if big(&l) {
            self.alloc(l) // fresh anonymous pages are already zero
        } else {
            System.alloc_zeroed(l)
        }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if big(&l) {
            munmap(p.cast(), l.size());
        } else {
            System.dealloc(p, l)
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let nl = Layout::from_size_align_unchecked(new, l.align());
        if !big(&l) && !big(&nl) {
            return System.realloc(p, l, new);
        }
        let q = self.alloc(nl);
        if !q.is_null() {
            std::ptr::copy_nonoverlapping(p, q, l.size().min(new));
            self.dealloc(p, l);
        }
        q
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn big_vec_roundtrip() {
        // runs through the global allocator: small -> big realloc, big zeroed, big free
        let mut v: Vec<u8> = Vec::with_capacity(1 << 20);
        v.resize(40 << 20, 7);
        assert!(v.iter().step_by(4096).all(|&b| b == 7));
        v.truncate(10);
        v.shrink_to_fit();
        assert_eq!(v, vec![7; 10]);
        let z = vec![0u16; 20 << 20];
        assert!(z.iter().step_by(4096).all(|&b| b == 0));
    }
}
