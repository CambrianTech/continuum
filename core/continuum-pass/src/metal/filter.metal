#include <metal_stdlib>
using namespace metal;

// The grid a kernel runs over, bound after its parameters.
struct Grid {
    uint wide;
    uint tall;
};

// filter/convolve.rs Weights.
struct Weights {
    int  taps[9];
    uint shift;
    int  bias;
};

// One plane's 3x3 convolution: filter/convolve.rs Convolve3::cpu. A neighbour past an edge is the edge's own cell;
// the sum and the bias are added in 64 bits, so an extreme weight saturates and never wraps.
kernel void convolve3(device const uchar *plane [[buffer(0)]],
                      device uchar       *made  [[buffer(1)]],
                      constant Weights   &w     [[buffer(2)]],
                      constant Grid      &g     [[buffer(3)]],
                      uint2 at [[thread_position_in_grid]]) {
    if (at.x >= g.wide || at.y >= g.tall) return;
    long sum = 0;
    for (int tap = 0; tap < 9; tap++) {
        uint x = uint(clamp(int(at.x) + tap % 3 - 1, 0, int(g.wide) - 1));
        uint y = uint(clamp(int(at.y) + tap / 3 - 1, 0, int(g.tall) - 1));
        sum += long(w.taps[tap]) * long(plane[y * g.wide + x]);
    }
    long sample = (sum >> long(min(w.shift, 63u))) + long(w.bias);
    made[at.y * g.wide + at.x] = uchar(sample < 0 ? 0 : (sample > 255 ? 255 : sample));
}
