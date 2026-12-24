// The fit's kernels in Metal: the integer steps of cpu/fit.rs, one output pixel per thread.
#include <metal_stdlib>
using namespace metal;

struct Fit {
    uint stride, left, top, pixel, red, green, blue;
    uint wide, rows, tall;
    uint across_reach, across_spans, across_weights;
    uint down_reach, down_spans, down_weights;
    uint shades, unused;
};

// A fixed-point sum starts at one half (1 << 21), so the shift by 22 rounds.
static inline int3 settle(int3 sum) { return clamp(sum >> 22, int3(0), int3(255)); }

kernel void fit_across(device const uchar *frame  [[buffer(0)]],
                       device const int   *tables [[buffer(1)]],
                       device uchar4      *working [[buffer(2)]],
                       constant Fit       &p      [[buffer(3)]],
                       uint2 at [[thread_position_in_grid]]) {
    if (at.x >= p.wide || at.y >= p.rows) return;
    device const int *span = tables + p.across_spans + at.x * 2;
    device const int *taps = tables + p.across_weights + at.x * p.across_reach;
    device const uchar *sample = frame + ulong(p.top + at.y) * p.stride + ulong(p.left + uint(span[0])) * p.pixel;
    int3 sum = int3(1 << 21);
    for (int tap = 0; tap < span[1]; tap++, sample += p.pixel) {
        sum += int3(sample[p.red], sample[p.green], sample[p.blue]) * taps[tap];
    }
    working[at.y * p.wide + at.x] = uchar4(uchar3(settle(sum)), 255);
}

kernel void fit_down(device const uchar4 *working [[buffer(0)]],
                     device const int    *tables  [[buffer(1)]],
                     device float        *fitted  [[buffer(2)]],
                     constant Fit        &p       [[buffer(3)]],
                     uint2 at [[thread_position_in_grid]]) {
    if (at.x >= p.wide || at.y >= p.tall) return;
    device const int *span = tables + p.down_spans + at.y * 2;
    device const int *taps = tables + p.down_weights + at.y * p.down_reach;
    int3 sum = int3(1 << 21);
    for (int tap = 0; tap < span[1]; tap++) {
        sum += int3(working[uint(span[0] + tap) * p.wide + at.x].rgb) * taps[tap];
    }
    uint3 shade = uint3(settle(sum)) + uint3(0, 256, 512) + p.shades;
    device float *stored = fitted + (at.y * p.wide + at.x) * 3;
    stored[0] = as_type<float>(tables[shade.r]);
    stored[1] = as_type<float>(tables[shade.g]);
    stored[2] = as_type<float>(tables[shade.b]);
}
