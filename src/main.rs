use std::{cell::OnceCell, process::exit, sync::OnceLock};

use libredox::flag::O_RDONLY;

use crate::memory::NumaMemory;

mod memory;

struct NumaNode {
    cpus: Vec<u32>,
    memories: Vec<NumaMemory>,
    distances: Vec<(u32, u8)>,
}

static NODES: OnceLock<Vec<NumaNode>> = OnceLock::new();

fn init() {
    let numa_info_fd = libredox::call::open("/scheme/sys/numa", O_RDONLY, 0).unwrap();
    let mut numa_info = [0u8; 128 * 4 + 128 * 3 * size_of::<usize>()];
    let ret = libredox::call::read(numa_info_fd, numa_info.as_mut_slice()).unwrap();
    assert!(ret == numa_info.len());
}

fn main() {
    init();
}
