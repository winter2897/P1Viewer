// Live-view shader. Constants (LUMA, MID_GREY, TONE_GAMMA, CURVE_N) are
// prepended from color.rs. `shade` mirrors color::shade line for line.

struct U {
    quad: array<vec4<f32>, 4>, // per strip vertex: ndc.xy, frame uv.xy
    gain: vec4<f32>,           // rgb gain, w = contrast power
    tone: vec4<f32>,           // shadows, highlights, brightness power, lut strength
    m0: vec4<f32>, m1: vec4<f32>, m2: vec4<f32>, // hue*sat matrix rows
    g0: vec4<f32>, g1: vec4<f32>, g2: vec4<f32>, // frame uv -> source uv
    dmin: vec4<f32>, dmax: vec4<f32>,            // LUT domain
    flags: vec4<u32>,          // nearest, curves on, lut size (0 = off), target is *Srgb
}

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> curve: array<vec4<f32>>;
@group(1) @binding(0) var img: texture_2d<f32>;
@group(1) @binding(1) var s_lin: sampler;
@group(1) @binding(2) var s_near: sampler;
@group(2) @binding(0) var<storage, read> lut: array<f32>;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VOut {
    let q = u.quad[i];
    return VOut(vec4<f32>(q.xy, 0.0, 1.0), q.zw);
}

fn srgb_to_lin(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}
fn lin_to_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}

fn curve_at(x: f32) -> vec4<f32> {
    let f = clamp(x, 0.0, 1.0) * f32(CURVE_N - 1u);
    let i = min(u32(f), CURVE_N - 2u);
    return mix(curve[i], curve[i + 1u], f - f32(i));
}

fn lut_at(i: vec3<u32>, n: u32) -> vec3<f32> {
    let k = 3u * (i.x + i.y * n + i.z * n * n);
    return vec3<f32>(lut[k], lut[k + 1u], lut[k + 2u]);
}

fn lut3d(c: vec3<f32>) -> vec3<f32> {
    let n = u.flags.z;
    let f = clamp((c - u.dmin.xyz) / (u.dmax.xyz - u.dmin.xyz), vec3<f32>(0.0), vec3<f32>(1.0)) * f32(n - 1u);
    let i = min(vec3<u32>(f), vec3<u32>(n - 2u));
    let w = f - vec3<f32>(i);
    let c00 = mix(lut_at(i, n), lut_at(i + vec3<u32>(1u, 0u, 0u), n), w.x);
    let c10 = mix(lut_at(i + vec3<u32>(0u, 1u, 0u), n), lut_at(i + vec3<u32>(1u, 1u, 0u), n), w.x);
    let c01 = mix(lut_at(i + vec3<u32>(0u, 0u, 1u), n), lut_at(i + vec3<u32>(1u, 0u, 1u), n), w.x);
    let c11 = mix(lut_at(i + vec3<u32>(0u, 1u, 1u), n), lut_at(i + vec3<u32>(1u, 1u, 1u), n), w.x);
    return mix(mix(c00, c10, w.y), mix(c01, c11, w.y), w.z);
}

fn shade(lin: vec3<f32>) -> vec3<f32> {
    var c = lin * u.gain.rgb;
    let l = dot(c, LUMA);
    if (l > 0.0) {
        let p = pow(l, 1.0 / TONE_GAMMA);
        let q = clamp(p, 0.0, 1.0);
        let d = u.tone.x * q * pow(1.0 - q, 3.0) + u.tone.y * (1.0 - q) * q * q * q;
        c *= pow(max(1.0 + d / p, 0.0), TONE_GAMMA);
    }
    c = MID_GREY * pow(max(c, vec3<f32>(1e-10)) / MID_GREY, vec3<f32>(u.gain.w));
    c = pow(max(c, vec3<f32>(0.0)), vec3<f32>(u.tone.z));
    c = vec3<f32>(dot(u.m0.xyz, c), dot(u.m1.xyz, c), dot(u.m2.xyz, c));
    var e = lin_to_srgb(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)));
    if (u.flags.y != 0u) {
        e = vec3<f32>(curve_at(e.r).r, curve_at(e.g).g, curve_at(e.b).b);
    }
    if (u.flags.z != 0u) {
        e = mix(e, lut3d(e), u.tone.w);
    }
    return e;
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    let h = vec3<f32>(in.uv, 1.0);
    let z = dot(u.g2.xyz, h);
    let suv = vec2<f32>(dot(u.g0.xyz, h), dot(u.g1.xyz, h)) / z;
    var s: vec4<f32>;
    if (u.flags.x != 0u) {
        s = textureSample(img, s_near, suv);
    } else {
        s = textureSample(img, s_lin, suv);
    }
    var e = shade(srgb_to_lin(s.rgb));
    if (u.flags.w != 0u) {
        e = srgb_to_lin(e); // hardware re-encodes on an *Srgb target
    }
    return vec4<f32>(e, 1.0);
}

// ---- mipmap generation: 2x2 box in linear light, re-encoded to sRGB, rendered
// in row bands into a small scratch target (then copied into the mip level).

@group(0) @binding(0) var mip_src: texture_2d<f32>;
@group(0) @binding(1) var<uniform> mip_y0: vec4<u32>; // x: first row of this band

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_mip(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let d = vec2<i32>(textureDimensions(mip_src)) - 1;
    let b = (vec2<i32>(pos.xy) + vec2<i32>(0, i32(mip_y0.x))) * 2;
    var acc = vec3<f32>(0.0);
    for (var k = 0; k < 4; k++) {
        acc += srgb_to_lin(textureLoad(mip_src, min(b + vec2<i32>(k & 1, k >> 1), d), 0).rgb);
    }
    return vec4<f32>(lin_to_srgb(acc * 0.25), 1.0);
}
