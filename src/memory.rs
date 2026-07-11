use std::range::Range;

#[derive(Debug)]
pub struct NumaMemory {
    pub start: usize,
    pub len: usize,
    pub node_id: u32,
}

pub struct NumaMemoryScheme {
    pub pids: Vec<usize>,
    pub regions: Vec<Range<usize>>,
}
