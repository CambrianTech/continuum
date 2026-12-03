// gpu-probe: can a GPU on this Mac run one compute kernel at all? Metal only, no llama.cpp, so a
// failure here is the OS, the driver or the GPU's power state, never the engine.
//
//   probe --list     one line per device: index, name, low-power, removable, unified, metal3
//   probe <index>    run one device: queue, buffer, pipeline, one dispatch; prints a JSON verdict
//
// Run each device in its OWN process (gpu-probe.sh does): a driver that wedges leaves the
// process in uninterruptible wait, and only the process boundary keeps the caller alive.
import Metal
import Foundation

func emit(_ fields: [String: Any]) {
    let data = try! JSONSerialization.data(withJSONObject: fields, options: [.sortedKeys])
    print(String(data: data, encoding: .utf8)!)
    fflush(stdout)
}

let devices = MTLCopyAllDevices()
let args = CommandLine.arguments
if args.count < 2 || args[1] == "--list" {
    for (n, d) in devices.enumerated() {
        emit(["index": n, "name": d.name, "low_power": d.isLowPower, "removable": d.isRemovable,
              "unified_memory": d.hasUnifiedMemory, "metal3": d.supportsFamily(.metal3)])
    }
    exit(0)
}
guard let n = Int(args[1]), n >= 0, n < devices.count else {
    FileHandle.standardError.write("no device \(args[1]); see --list\n".data(using: .utf8)!)
    exit(2)
}
let d = devices[n]
// Each step says it started (stderr) before it runs: a hang names the step it hung in.
func step(_ s: String) { FileHandle.standardError.write("step \(s)\n".data(using: .utf8)!) }

let src = """
#include <metal_stdlib>
using namespace metal;
kernel void k(device uint *out [[buffer(0)]], uint i [[thread_position_in_grid]],
              uint w [[threads_per_simdgroup]]) { out[i] = w; }
"""
step("queue")
guard let q = d.makeCommandQueue() else { emit(["index": n, "name": d.name, "verdict": "error", "step": "queue"]); exit(1) }
step("buffer")
guard let b = d.makeBuffer(length: 4096, options: .storageModeShared) else { emit(["index": n, "name": d.name, "verdict": "error", "step": "buffer"]); exit(1) }
step("pipeline")
let lib = try! d.makeLibrary(source: src, options: nil)
let p = try! d.makeComputePipelineState(function: lib.makeFunction(name: "k")!)
step("dispatch")
let cb = q.makeCommandBuffer()!
let e = cb.makeComputeCommandEncoder()!
e.setComputePipelineState(p)
e.setBuffer(b, offset: 0, index: 0)
e.dispatchThreads(MTLSize(width: 64, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 64, height: 1, depth: 1))
e.endEncoding()
cb.commit()
cb.waitUntilCompleted()
let seen = b.contents().bindMemory(to: UInt32.self, capacity: 64)[0]
emit(["index": n, "name": d.name, "verdict": cb.status == .completed ? "ok" : "error",
      "pipeline_width": p.threadExecutionWidth, "kernel_simd_width": Int(seen),
      "max_threads": p.maxTotalThreadsPerThreadgroup, "metal3": d.supportsFamily(.metal3)])
