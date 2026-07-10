#[derive(Debug)]
pub struct NumaMemory {
    pub start: usize,
    pub len: usize,
    pub node_id: u32,
}
