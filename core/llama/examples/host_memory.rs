//! What this build's devices say of host memory before any model loads: `cargo run -p llama --example host_memory`
//! (with `--features metal` on a Mac). The M5 answers Viewed for an offloading launch; a discrete GPU answers Copied.

fn main() {
    for offload in [true, false] {
        println!("offload {offload}: {:?}", llama::HostMemory::before_load(offload));
    }
}
