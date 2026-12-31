// The fit's kernels in Metal: the integer steps of cpu/fit.rs, one output pixel per thread.
#include <metal_stdlib>
using namespace metal;

// Where one axis's taps are in the tables.
struct TapsAt { uint reach, spans, weights; };
// Where a fitted pixel's colours go, in floats: red at step times its place in row order, the others plane apart.
struct Lies { uint step, plane; };

// origin is the byte of the part's first stored sample; along and next are the bytes to the next sample along
// the axis this pass resamples and to the next of its rows (a pixel and a stride, or the other way round for
// a surface a quarter turn from upright). A reversed axis has reversed taps, so the walk is always forwards.
struct Fit {
    uint origin, along, next;
    uint red, green, blue;
    uint wide, rows, tall;
    TapsAt across, down;
    uint shades, into;
    Lies fitted;
};

struct Planes {
    uint wide, tall;
    TapsAt luma, chroma;
    uint u_rows, v_rows, v_channel;
    uint matrix, shades;
    Lies fitted;
};

// A fixed-point sum starts at one half (1 << 21), so the shift by 22 rounds.
static inline int3 settle(int3 sum) { return clamp(sum >> 22, int3(0), int3(255)); }

kernel void fit_across(device const uchar *frame  [[buffer(0)]],
                       device const int   *tables [[buffer(1)]],
                       device uchar4      *working [[buffer(2)]],
                       constant Fit       &p      [[buffer(3)]],
                       uint2 at [[thread_position_in_grid]]) {
    if (at.x >= p.wide || at.y >= p.rows) return;
    device const int *span = tables + p.across.spans + at.x * 2;
    device const int *taps = tables + p.across.weights + at.x * p.across.reach;
    device const uchar *sample = frame + p.origin + ulong(at.y) * p.next + ulong(uint(span[0])) * p.along;
    int3 sum = int3(1 << 21);
    for (int tap = 0; tap < span[1]; tap++, sample += p.along) {
        sum += int3(sample[p.red], sample[p.green], sample[p.blue]) * taps[tap];
    }
    working[p.into + at.y * p.wide + at.x] = uchar4(uchar3(settle(sum)), 255);
}

kernel void fit_down(device const uchar4 *working [[buffer(0)]],
                     device const int    *tables  [[buffer(1)]],
                     device float        *fitted  [[buffer(2)]],
                     constant Fit        &p       [[buffer(3)]],
                     uint2 at [[thread_position_in_grid]]) {
    if (at.x >= p.wide || at.y >= p.tall) return;
    device const int *span = tables + p.down.spans + at.y * 2;
    device const int *taps = tables + p.down.weights + at.y * p.down.reach;
    int3 sum = int3(1 << 21);
    for (int tap = 0; tap < span[1]; tap++) {
        sum += int3(working[uint(span[0] + tap) * p.wide + at.x].rgb) * taps[tap];
    }
    uint3 shade = uint3(settle(sum)) + uint3(0, 256, 512) + p.shades;
    device float *stored = fitted + (at.y * p.wide + at.x) * p.fitted.step;
    stored[0] = as_type<float>(tables[shade.r]);
    stored[p.fitted.plane] = as_type<float>(tables[shade.g]);
    stored[p.fitted.plane * 2] = as_type<float>(tables[shade.b]);
}

// One fitted sample's sum down a column of working rows, kept with 6 fraction bits (the sum starts at the half
// that rounds the shift by 22 - 6): a sample 0 to 255, times 64.
static inline int fine(device const uchar4 *rows, device const int *tables, TapsAt down, uint wide, uint2 at, uint channel) {
    device const int *span = tables + down.spans + at.y * 2;
    device const int *taps = tables + down.weights + at.y * down.reach;
    int sum = 1 << 15;
    for (int tap = 0; tap < span[1]; tap++) {
        sum += int(rows[uint(span[0] + tap) * wide + at.x][channel]) * taps[tap];
    }
    return clamp(sum >> 16, 0, 255 << 6);
}

kernel void fit_down_planes(device const uchar4 *working [[buffer(0)]],
                            device const int    *tables  [[buffer(1)]],
                            device float        *fitted  [[buffer(2)]],
                            constant Planes     &p       [[buffer(3)]],
                            uint2 at [[thread_position_in_grid]]) {
    if (at.x >= p.wide || at.y >= p.tall) return;
    int y = fine(working, tables, p.luma, p.wide, at, 0);
    int u = fine(working + p.u_rows, tables, p.chroma, p.wide, at, 0);
    int v = fine(working + p.v_rows, tables, p.chroma, p.wide, at, p.v_channel);
    device const int *m = tables + p.matrix;
    device float *stored = fitted + (at.y * p.wide + at.x) * p.fitted.step;
    for (uint channel = 0; channel < 3; channel++, m += 4) {
        // the constant carries the half that rounds the shift by 13 + 6
        int shade = clamp((m[0] * y + m[1] * u + m[2] * v + m[3]) >> 19, 0, 255);
        stored[channel * p.fitted.plane] = as_type<float>(tables[p.shades + channel * 256 + uint(shade)]);
    }
}

struct Luma {
    uint wide, tall;
    TapsAt down;
    uint level;
};

// The luma plane's working rows down into one full-range byte a pixel: cpu/fit.rs down_luma.
kernel void fit_down_luma(device const uchar4 *working [[buffer(0)]],
                          device const int    *tables  [[buffer(1)]],
                          device uchar        *plane   [[buffer(2)]],
                          constant Luma       &p       [[buffer(3)]],
                          uint2 at [[thread_position_in_grid]]) {
    if (at.x >= p.wide || at.y >= p.tall) return;
    device const int *span = tables + p.down.spans + at.y * 2;
    device const int *taps = tables + p.down.weights + at.y * p.down.reach;
    int sum = 1 << 21;
    for (int tap = 0; tap < span[1]; tap++) {
        sum += int(working[uint(span[0] + tap) * p.wide + at.x].r) * taps[tap];
    }
    plane[at.y * p.wide + at.x] = uchar(tables[p.level + uint(clamp(sum >> 22, 0, 255))]);
}
