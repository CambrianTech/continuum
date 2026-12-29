// A deterministic edge fixture. The only host read is a four-sample check.
@group(0) @binding(0) var src: texture_2d<u32>;
@group(0) @binding(1) var dst: texture_storage_2d<r32uint, write>;

fn put(p: vec2u, value: u32) {
    textureStore(dst, vec2i(p), vec4u(value, 0u, 0u, 0u));
}

@compute @workgroup_size(8, 8)
fn dark(@builtin(global_invocation_id) id: vec3u) {
    if (all(id.xy < textureDimensions(dst))) { put(id.xy, 0u); }
}

@compute @workgroup_size(8, 8)
fn bright(@builtin(global_invocation_id) id: vec3u) {
    if (all(id.xy < textureDimensions(dst))) { put(id.xy, 255u); }
}

@group(0) @binding(2) var right: texture_2d<u32>;

fn mosaic(p: vec2i) -> i32 {
    let q = clamp(p, vec2i(0), vec2i(textureDimensions(dst)) - vec2i(1));
    let seam = i32(textureDimensions(src).x);
    if (q.x < seam) { return i32(textureLoad(src, q, 0).r); }
    return i32(textureLoad(right, q - vec2i(seam, 0), 0).r);
}

fn pixel(p: vec2i) -> i32 {
    let last = vec2i(textureDimensions(src)) - vec2i(1);
    return i32(textureLoad(src, clamp(p, vec2i(0), last), 0).r);
}

@compute @workgroup_size(8, 8)
fn gaussian(@builtin(global_invocation_id) id: vec3u) {
    if (any(id.xy >= textureDimensions(dst))) { return; }
    var sum = 0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let weight = (2 - abs(x)) * (2 - abs(y));
            sum += weight * mosaic(vec2i(id.xy) + vec2i(x, y));
        }
    }
    put(id.xy, u32(sum + 8) / 16u);
}

@compute @workgroup_size(8, 8)
fn sobel(@builtin(global_invocation_id) id: vec3u) {
    if (any(id.xy >= textureDimensions(dst))) { return; }
    var gradient = vec2i(0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let weight = vec2i(x * (2 - abs(y)), y * (2 - abs(x)));
            gradient += weight * pixel(vec2i(id.xy) + vec2i(x, y));
        }
    }
    let magnitude = abs(gradient.x) + abs(gradient.y);
    put(id.xy, min(255u, u32(magnitude) / 4u));
}
