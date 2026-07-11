use std::{
    collections::HashMap,
    fs::{File, exists},
    os::fd,
    process::exit,
    sync::OnceLock,
};

use event::{EventFlags, EventQueue};
use libredox::flag::O_RDONLY;
use redox_daemon::Daemon;
use redox_scheme::{
    OpenResult, Socket,
    scheme::{SchemeState, SchemeSync, register_sync_scheme},
};
use syscall::{
    EAGAIN, EEXIST, EINVAL, ENODATA, ENOENT, ENOSYS, Error, O_CREAT, schemev2::NewFdFlags,
};

use crate::memory::{NumaMemory, NumaMemoryScheme};

mod memory;

#[derive(Default, Debug)]
struct NumaNode {
    cpus: Vec<u32>,
    memories: Vec<NumaMemory>,
    distances: Vec<(u32, u8)>,
}

static NUMA_NODES: OnceLock<HashMap<u32, NumaNode>> = OnceLock::new();

const NUM_ELEMENTS: usize = 128 * 4 + 128 * 3 * size_of::<usize>();

fn numa_nodes() -> &'static HashMap<u32, NumaNode> {
    NUMA_NODES.get().unwrap()
}

fn init() -> [u8; NUM_ELEMENTS] {
    let numa_info_fd = libredox::call::open("/scheme/sys/numa", O_RDONLY, 0).unwrap();
    let mut numa_info = [0u8; NUM_ELEMENTS];
    let ret = libredox::call::read(numa_info_fd, numa_info.as_mut_slice()).unwrap();
    assert!(ret == numa_info.len());
    libredox::call::close(numa_info_fd).unwrap();
    numa_info
}

fn init_distances() -> Option<Vec<u8>> {
    let numa_info_fd = libredox::call::open("/scheme/sys/numa_dist", O_RDONLY, 0).unwrap();
    let mut distance_info = Vec::with_capacity(128 * 127);
    distance_info.fill(0);
    unsafe {
        distance_info.set_len(distance_info.capacity());
    }
    let result = match libredox::call::read(numa_info_fd, distance_info.as_mut_slice()) {
        Ok(_) => Some(()),
        Err(e) if e.errno() == ENODATA => None,

        Err(e) => {
            libredox::call::close(numa_info_fd).unwrap();
            panic!("Unknown error while querying distance info: {:?}", e)
        }
    };
    result?;
    libredox::call::close(numa_info_fd).unwrap();

    return Some(distance_info);
}

fn parse(numa_info: [u8; NUM_ELEMENTS], distances: Option<Vec<u8>>) {
    let dom_node_map_fd = libredox::call::open("/scheme/sys/numa_dom", O_RDONLY, 0).unwrap();
    let mut dom_node_map_buf = [0u8; 128 * 4];
    libredox::call::read(dom_node_map_fd, dom_node_map_buf.as_mut_slice()).unwrap();
    let mut dom_node_map = Vec::with_capacity(128);
    for i in (0..128 * 4).step_by(4) {
        let mut dom = [0u8; 4];
        dom.copy_from_slice(&dom_node_map_buf[i..i + 4]);
        dom_node_map.push(u32::from_ne_bytes(dom));
    }

    let mut nodes = HashMap::<u32, NumaNode>::new();
    for (cpu_id, i) in (0..128 * 4).step_by(4).enumerate() {
        let mut node_id = [0u8; 4];
        node_id.copy_from_slice(&numa_info[i..i + 4]);
        let node_id = u32::from_ne_bytes(node_id);
        if node_id == u32::MAX {
            continue;
        }
        if let Some(node) = nodes.get_mut(&node_id) {
            node.cpus.push(cpu_id as u32);
        } else {
            let mut node = NumaNode::default();
            node.cpus.push(cpu_id as u32);
            nodes.insert(node_id, node);
        }
    }

    for i in (128 * 4..).step_by(size_of::<usize>() * 3) {
        let buf = &numa_info[i..i + size_of::<usize>() * 3];
        let mut start = [0u8; size_of::<usize>()];
        let mut len = [0u8; size_of::<usize>()];
        let mut node_id = [0u8; size_of::<usize>()];

        start.copy_from_slice(&buf[0..size_of::<usize>()]);
        len.copy_from_slice(&buf[size_of::<usize>()..2 * size_of::<usize>()]);
        node_id.copy_from_slice(&buf[2 * size_of::<usize>()..3 * size_of::<usize>()]);

        let (start, len, node_id) = (
            usize::from_ne_bytes(start),
            usize::from_ne_bytes(len),
            usize::from_ne_bytes(node_id) as u32,
        );

        if len == 0 {
            break;
        }
        if let Some(node) = nodes.get_mut(&node_id) {
            node.memories.push(NumaMemory {
                start,
                len,
                node_id,
            });
        } else {
            let mut node = NumaNode::default();
            node.memories.push(NumaMemory {
                start,
                len,
                node_id,
            });
            nodes.insert(node_id, node);
        }
    }
    let num_nodes = nodes.len() as u32;

    if let Some(distances) = distances {
        for i in 0..num_nodes {
            for j in i..num_nodes {
                if i == j {
                    continue;
                }
                nodes
                    .get_mut(&dom_node_map[i as usize])
                    .unwrap()
                    .distances
                    .push((j, distances[(i + num_nodes * j) as usize]));
                nodes
                    .get_mut(&dom_node_map[j as usize])
                    .unwrap()
                    .distances
                    .push((i, distances[(i + num_nodes * j) as usize]));
            }
        }

        for node in nodes.values_mut() {
            node.distances.sort_by_key(|(_, dist)| *dist);
            node.distances.shrink_to_fit();
        }
    } else {
        let num_nodes = nodes.len();
        for (i, node) in nodes.values_mut().enumerate() {
            for j in 0..num_nodes {
                if i == j {
                    continue;
                }
                node.distances.push((j as u32, 20));
            }
            node.distances.shrink_to_fit();
        }
    }

    NUMA_NODES.set(nodes).unwrap();
}

pub struct NumaScheme {
    memory_schemes: NumaMemoryScheme,
}

impl NumaScheme {
    pub fn new() -> Self {
        Self {
            memory_schemes: NumaMemoryScheme {
                pids: Vec::new(),
                regions: Vec::new(),
            },
        }
    }
}

impl SchemeSync for NumaScheme {
    fn openat(
        &mut self,
        fd: usize,
        path: &str,
        flags: usize,
        _: u32,
        _: &redox_scheme::CallerCtx,
    ) -> syscall::Result<redox_scheme::OpenResult> {
        println!("OPENING NUMA");
        let comp: Vec<&str> = path.split("/").collect();
        match *comp.get(0).unwrap() {
            "mem" => {
                let pid = comp.get(1).ok_or(Error::new(EINVAL))?;
                println!("{}", pid);
                if pid.contains("-") {
                    return Err(Error::new(ENOSYS));
                }
                let pid = pid.parse::<usize>().map_err(|e| Error::new(EINVAL))?;
                if flags & O_CREAT != 0 {
                    if let Ok(_) = self.memory_schemes.pids.binary_search(&pid) {
                        return Err(Error::new(EEXIST));
                    }
                    self.memory_schemes.pids.push(pid);
                    return Ok(OpenResult::ThisScheme {
                        number: pid,
                        flags: NewFdFlags::default(),
                    });
                }
                return Err(Error::new(EINVAL));
            }
            _ => return Err(Error::new(ENOENT)),
        }
    }

    fn scheme_root(&mut self) -> syscall::Result<usize> {
        Ok(usize::MAX)
    }
}

fn daemon(daemon: Daemon) -> ! {
    parse(init(), init_distances());
    let scheme_file = Socket::create().unwrap();
    let event_queue = EventQueue::new().unwrap();

    event::user_data!(
        enum Source {
            Scheme,
        }
    );

    event_queue
        .subscribe(scheme_file.inner().raw(), Source::Scheme, EventFlags::READ)
        .unwrap();

    let mut scheme = NumaScheme::new();
    let mut scheme_state = SchemeState::new();
    register_sync_scheme(&scheme_file, "numa", &mut scheme).unwrap();
    daemon.ready().unwrap();
    File::create("/scheme/numa").unwrap();

    for event in event_queue {
        match event.unwrap().user_data {
            Source::Scheme => loop {
                let request = match scheme_file.next_request(redox_scheme::SignalBehavior::Restart)
                {
                    Ok(Some(request)) => request,
                    Ok(None) => exit(0),
                    Err(e) if e.errno == EAGAIN => break,
                    Err(e) => panic!("{:?}", e),
                };
                let response = match request.kind() {
                    redox_scheme::RequestKind::Call(call_request) => {
                        call_request.handle_sync(&mut scheme, &mut scheme_state)
                    }
                    _ => continue,
                };
                scheme_file
                    .write_response(response, redox_scheme::SignalBehavior::Restart)
                    .unwrap();
            },
        }
    }

    unreachable!();
}

fn main() {
    let _ = Daemon::new(daemon).unwrap();
}
