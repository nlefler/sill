// Video: NV12 (R8 luma + RG8 chroma) to RGB. Overlay: a straight-alpha RGBA quad (cursor, HUD).

struct Quad {
    // NDC rectangle: x0, y0 (bottom), x1, y1 (top).
    rect: vec4<f32>,
    // Video: kr, kb, full range (1) or limited (0), unused.
    params: vec4<f32>,
    // Video: the part of the texture the picture covers (x, y); an imported dmabuf is the aligned surface.
    // Then what a sample of 1.0 is in 8-bit codes, and the curve (0 SDR, 1 PQ, 2 HLG).
    crop: vec4<f32>,
}

@group(0) @binding(0) var<uniform> q: Quad;
@group(0) @binding(1) var tex0: texture_2d<f32>;
@group(0) @binding(2) var tex1: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    let c = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    var o: VOut;
    o.pos = vec4<f32>(mix(q.rect.x, q.rect.z, c.x), mix(q.rect.w, q.rect.y, c.y), 0.0, 1.0);
    o.uv = c;
    return o;
}

// A code of an HDR curve to times ordinary white: PQ's 100 nits, HLG's 75 in 100.
fn times_white(v: vec3<f32>) -> vec3<f32> {
    let e = clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
    if (q.crop.w < 1.5) {
        let p = pow(e, vec3<f32>(32.0 / 2523.0));
        return pow(max(p - 3424.0 / 4096.0, vec3<f32>(0.0)) / (2413.0 / 128.0 - 2392.0 / 128.0 * p), vec3<f32>(16384.0 / 2610.0)) * 100.0;
    }
    let scene = select((exp((e - 0.55991073) / 0.17883277) + 0.28466892) / 12.0, e * e / 3.0, e <= vec3<f32>(0.5));
    return pow(scene / 0.26496256, vec3<f32>(1.2));
}

// Extended sRGB: an ordinary picture's code, going on past 1 for what is brighter than white and below 0 for a colour
// outside its gamut.
fn to_srgb(v: vec3<f32>) -> vec3<f32> {
    let a = abs(v);
    return sign(v) * select(1.055 * pow(a, vec3<f32>(1.0 / 2.4)) - 0.055, a * 12.92, a <= vec3<f32>(0.0031308));
}

fn to_linear(v: vec3<f32>) -> vec3<f32> {
    let a = abs(v);
    return sign(v) * select(pow((a + 0.055) / 1.055, vec3<f32>(2.4)), a / 12.92, a <= vec3<f32>(0.04045));
}

@fragment
fn fs_video(i: VOut) -> @location(0) vec4<f32> {
    let dim = vec2<f32>(textureDimensions(tex0));
    let uv = clamp(i.uv * q.crop.xy, vec2<f32>(0.5) / dim, q.crop.xy - vec2<f32>(0.5) / dim);
    let y = textureSample(tex0, samp, uv).r * q.crop.z;
    let c = textureSample(tex1, samp, uv).rg * q.crop.z;
    var yy: f32;
    var cb: f32;
    var cr: f32;
    if (q.params.z < 0.5) {
        yy = (y - 16.0) / 219.0;
        cb = (c.x - 128.0) / 224.0;
        cr = (c.y - 128.0) / 224.0;
    } else {
        yy = y / 255.0;
        cb = (c.x - 128.0) / 255.0;
        cr = (c.y - 128.0) / 255.0;
    }
    let kr = q.params.x;
    let kb = q.params.y;
    let kg = 1.0 - kr - kb;
    let r = yy + 2.0 * (1.0 - kr) * cr;
    let b = yy + 2.0 * (1.0 - kb) * cb;
    let g = (yy - kr * r - kb * b) / kg;
    if (q.crop.w > 0.5) {
        // The curve, then BT.2020's primaries to an ordinary picture's. A target that ends at white cuts it off there.
        let l = times_white(vec3<f32>(r, g, b));
        let s = vec3<f32>(dot(l, vec3<f32>(1.6605, -0.5876, -0.0728)), dot(l, vec3<f32>(-0.1246, 1.1329, -0.0083)), dot(l, vec3<f32>(-0.0182, -0.1006, 1.1187)));
        return vec4<f32>(to_srgb(s), 1.0);
    }
    return vec4<f32>(clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

@fragment
fn fs_overlay(i: VOut) -> @location(0) vec4<f32> {
    return textureSample(tex0, samp, i.uv);
}

// The finished window, in extended sRGB, to an HDR surface's linear light: 1.0 is the screen's ordinary white.
@fragment
fn fs_light(i: VOut) -> @location(0) vec4<f32> {
    return vec4<f32>(to_linear(textureLoad(tex0, vec2<i32>(i.pos.xy), 0).rgb), 1.0);
}
