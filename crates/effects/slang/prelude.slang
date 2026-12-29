// ===========================================================================================================
// Spectrify effect prelude. Prepended to every effect program.
//
// An effect is `float4 effect(Sample s)`: the colour (rgb, a = opacity) at ONE point of the virtual canvas.
// It is evaluated only where LEDs sit. Everything here compiles to SPIR-V (GPU) and to WGSL (CPU interpreter),
// so stick to scalars, vectors, structs, arrays, loops and the usual math library (no matrices, textures or
// atomics).
// ===========================================================================================================

[[vk::binding(0, 0)]] StructuredBuffer<float4> gSampleA;  // xy = canvas position, zw = uv over the canvas view
[[vk::binding(1, 0)]] StructuredBuffer<float4> gSampleB;  // xy = zone-local 0..1, z = index in zone, w = LEDs in zone
[[vk::binding(2, 0)]] StructuredBuffer<float> gGlobals;   // see the offsets below
[[vk::binding(3, 0)]] RWStructuredBuffer<float4> gOutput;
[[vk::binding(4, 0)]] RWStructuredBuffer<float4> gState;   // per-LED memory between frames, see `//! state`

// `precise` keeps a GPU compiler from fusing multiply-adds (SPIR-V NoContraction). The CPU targets (WGSL for the
// interpreter, C++/LLVM for native code) evaluate every operation in IEEE order anyway and do not accept the keyword in
// their output, so there it is dropped: write `FP_PRECISE`, not `precise`.
#ifdef SPECTRIFY_NO_PRECISE
#define FP_PRECISE
#else
#define FP_PRECISE precise
#endif

static const float PI = 3.14159265358979;
static const float TAU = 6.28318530717959;

struct Sample
{
    float2 pos;    // canvas units (e.g. centimetres)
    float2 uv;     // 0..1 over the canvas view; outside 0..1 for LEDs beyond an explicit view
    float2 local;  // 0..1 inside the sample's own zone
    uint index;    // LED index inside its zone
    uint count;    // LEDs in its zone
};

struct Audio
{
    float level;      // 0..1 overall loudness
    float peak;       // 0..1
    float beat;       // 1 on the frame a beat is detected, else 0
    float beatEnv;    // 1 at a beat, decaying smoothly to 0 afterwards
    float bass;       // 0..1
    float mids;
    float treble;
};

float time() { return gGlobals[0]; }
float deltaTime() { return gGlobals[1]; }
float2 viewMin() { return float2(gGlobals[4], gGlobals[5]); }
float2 viewSize() { return float2(gGlobals[6], gGlobals[7]); }

Audio audio()
{
    Audio a;
    a.level = gGlobals[8];
    a.peak = gGlobals[9];
    a.beat = gGlobals[10];
    a.beatEnv = gGlobals[11];
    a.bass = gGlobals[12];
    a.mids = gGlobals[13];
    a.treble = gGlobals[14];
    return a;
}

// The last eight beats, newest first (`i` = 0..7): when each happened on `time()`'s clock and how strong it was (0 when there has not been one).
// `beatCount()` is how many beats there have been, so `beatCount() - i` is a number that belongs to that beat for good: hash it and every beat has
// its own random colour, place and speed that stays the same for as long as it is on screen.
float beatCount() { return gGlobals[40]; }
float beatTime(int i) { return gGlobals[41 + clamp(i, 0, 7)]; }
float beatPower(int i) { return gGlobals[49 + clamp(i, 0, 7)]; }

// Spectrum band `i` (0..15), smoothed on the host. `bandAt(0.5)` interpolates across the whole spectrum.
float band(int i) { return gGlobals[16 + clamp(i, 0, 15)]; }
float bandAt(float t)
{
    float x = clamp(t, 0.0, 1.0) * 15.0;
    int i = int(floor(x));
    return lerp(band(i), band(i + 1), x - float(i));
}

// ---- helpers ------------------------------------------------------------------------------------------

float2 rot(float2 p, float a)
{
    float c = cos(a);
    float s = sin(a);
    return float2(p.x * c - p.y * s, p.x * s + p.y * c);
}

// Position along a direction (degrees, 0 = left to right, 90 = bottom to top), 0..1 across the canvas view.
float along(Sample s, float degrees)
{
    float a = radians(degrees);
    float2 d = float2(cos(a), sin(a));
    return dot(s.uv - 0.5, d) + 0.5;
}

float3 hsv(float h, float sat, float val)
{
    float3 k = float3(1.0, 2.0 / 3.0, 1.0 / 3.0);
    float3 p = abs(frac(float3(h, h, h) + k) * 6.0 - 3.0);
    return val * lerp(float3(1.0, 1.0, 1.0), clamp(p - 1.0, 0.0, 1.0), sat);
}

uint hashU(uint x)
{
    uint h = x * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    return (h >> 22u) ^ h;
}

// Floating point: GPUs may contract a*b+c into one fused operation. Where a value is split with floor()/frac(),
// compute the fraction as `FP_PRECISE float f = x - floor(x);` (see vnoise) so every runtime splits it the same way.
//
// Randomness must come out identical on the GPU and the CPU runtime, so hashes only ever see INTEGERS (or floats
// floored to integer cells). Never hash the bits of a float (asuint(x)): a one-ulp difference between two
// implementations' arithmetic would give a completely different number.
float hash1(float2 p)
{
    return float(hashU(uint(int(floor(p.x))) * 73856093u ^ uint(int(floor(p.y))) * 19349663u) & 65535u) / 65535.0;
}

float hashCell(int x, int y, int seed)
{
    return float(hashU(uint(x) * 73856093u ^ uint(y) * 19349663u ^ uint(seed) * 83492791u) & 65535u) / 65535.0;
}

float vnoise(float2 p)
{
    int2 i = int2(floor(p));
    // `FP_PRECISE` (SPIR-V NoContraction) on the subtraction: otherwise a GPU compiler fuses `p - floor(p)` with the
    // multiply-add that produced p, so floor() sees p rounded and the fraction sees it unrounded, and the cell
    // index and the position inside the cell disagree. Use it whenever one value feeds both floor() and a
    // subtraction of it.
    FP_PRECISE float2 f = p - floor(p);
    float2 u = f * f * (3.0 - 2.0 * f);
    float a = hashCell(i.x, i.y, 0);
    float b = hashCell(i.x + 1, i.y, 0);
    float c = hashCell(i.x, i.y + 1, 0);
    float d = hashCell(i.x + 1, i.y + 1, 0);
    return lerp(lerp(a, b, u.x), lerp(c, d, u.x), u.y);
}

float fbm(float2 p)
{
    float v = 0.0;
    float amp = 0.5;
    for (int i = 0; i < 4; i++)
    {
        v += amp * vnoise(p);
        p = p * 2.0 + float2(17.0, 9.0);
        amp *= 0.5;
    }
    return v;
}


// ---- shadertoy-style inputs ------------------------------------------------------------------------------
// The canvas is a continuous 2D space measured in canvas units, not a screen of pixels: effects are evaluated only where LEDs
// are, but should be written as functions of position (`s.pos` in units, `uv` over the view, `centered(s)` for a unit-less
// frame) so they look the same however many LEDs there are or wherever they sit.

// Local date and time: x = year, y = month (1-12), z = day (1-31), w = seconds since midnight. Like shadertoy's iDate.
float4 date() { return float4(gGlobals[32], gGlobals[33], gGlobals[34], gGlobals[35]); }
float hourOfDay() { return gGlobals[35] / 3600.0; }
// The pointer in canvas units while it is over the editor's canvas (like iMouse.xy), 1 while pressed, and whether it is there at all.
float2 pointer() { return float2(gGlobals[36], gGlobals[37]); }
float pointerDown() { return gGlobals[38]; }
float pointerPresent() { return gGlobals[39]; }
int frameNumber() { return int(gGlobals[3]); }
// The canvas view (like iResolution, but in canvas units): its middle, and width over height.
float2 viewCenter() { return viewMin() + viewSize() * 0.5; }
float aspect() { return viewSize().x / max(viewSize().y, 1e-4); }

// ---- GLSL names ------------------------------------------------------------------------------------------
#define mix lerp
#define fract frac

float mod(float x, float y) { FP_PRECISE float r = x - y * floor(x / y); return r; }
float2 mod(float2 x, float y) { return float2(mod(x.x, y), mod(x.y, y)); }
float2 mod(float2 x, float2 y) { return float2(mod(x.x, y.x), mod(x.y, y.y)); }

// ---- coordinates ------------------------------------------------------------------------------------------

// Shadertoy's `(fragCoord - 0.5 * iResolution) / iResolution.y * 2`: the view centred on the origin, y from -1 to 1, x scaled by the
// aspect so a circle is a circle.
float2 centered(Sample s)
{
    return (s.uv - 0.5) * float2(aspect(), 1.0) * 2.0;
}

// Canvas units from the middle of the view.
float2 fromCenter(Sample s) { return s.pos - viewCenter(); }

// (angle in radians from -PI to PI, distance) of a point about the origin.
float2 polar(float2 p) { return float2(atan2(p.y, p.x), length(p)); }

// Position along the LED's own zone: 0 at its first LED, 1 at its last.
float ledT(Sample s) { return s.count > 1u ? float(s.index) / float(s.count - 1u) : 0.0; }

// ---- colour -----------------------------------------------------------------------------------------------

// Inigo Quilez's cosine palette: a + b * cos(TAU * (c * t + d)).
float3 palette(float t, float3 a, float3 b, float3 c, float3 d)
{
    return a + b * cos(TAU * (c * t + d));
}

float luma(float3 c) { return dot(c, float3(0.299, 0.587, 0.114)); }

// Black body glow, 0..1: black, red, orange, yellow, white.
float3 heat(float t)
{
    float x = saturate(t);
    return float3(saturate(x * 3.0), saturate(x * 3.0 - 1.0), saturate(x * 3.0 - 2.0));
}

// ---- shaping ----------------------------------------------------------------------------------------------

float remap(float x, float a, float b, float c, float d) { return c + (x - a) / (b - a) * (d - c); }
float tri(float x) { FP_PRECISE float f = x - floor(x); return abs(f * 2.0 - 1.0); }
float easeInOut(float t) { float x = saturate(t); return x * x * (3.0 - 2.0 * x); }
// Smooth minimum, for blending shapes into each other (metaballs).
float smin(float a, float b, float k)
{
    float h = max(k - abs(a - b), 0.0) / max(k, 1e-5);
    return min(a, b) - h * h * k * 0.25;
}

// ---- signed distance functions: negative inside, in the units of the point you give ---------------------------
float sdCircle(float2 p, float r) { return length(p) - r; }
float sdBox(float2 p, float2 half)
{
    float2 d = abs(p) - half;
    return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0);
}
float sdSegment(float2 p, float2 a, float2 b)
{
    float2 pa = p - a;
    float2 ba = b - a;
    float h = saturate(dot(pa, ba) / max(dot(ba, ba), 1e-9));
    return length(pa - ba * h);
}
float sdRing(float2 p, float r, float w) { return abs(length(p) - r) - w; }
// 1 inside the shape and falling to 0 over `soft` units outside it: an anti-aliased edge for any of the above.
float fillSdf(float d, float soft) { return 1.0 - smoothstep(0.0, max(soft, 1e-5), d); }

// ---- noise (all hash integer cells, so GPU and CPU agree) -------------------------------------------------
float hash11(float x) { return hash1(float2(x, 0.0)); }
float2 hash22(float2 p)
{
    int2 i = int2(floor(p));
    return float2(hashCell(i.x, i.y, 1), hashCell(i.x, i.y, 2));
}

// Gradient (Perlin-style) noise, about -0.7..0.7.
float gnoise(float2 p)
{
    int2 i = int2(floor(p));
    FP_PRECISE float2 f = p - floor(p);
    float2 u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    float2 g00 = float2(hashCell(i.x, i.y, 11), hashCell(i.x, i.y, 12)) * 2.0 - 1.0;
    float2 g10 = float2(hashCell(i.x + 1, i.y, 11), hashCell(i.x + 1, i.y, 12)) * 2.0 - 1.0;
    float2 g01 = float2(hashCell(i.x, i.y + 1, 11), hashCell(i.x, i.y + 1, 12)) * 2.0 - 1.0;
    float2 g11 = float2(hashCell(i.x + 1, i.y + 1, 11), hashCell(i.x + 1, i.y + 1, 12)) * 2.0 - 1.0;
    float a = dot(g00, f);
    float b = dot(g10, f - float2(1.0, 0.0));
    float c = dot(g01, f - float2(0.0, 1.0));
    float d = dot(g11, f - float2(1.0, 1.0));
    return lerp(lerp(a, b, u.x), lerp(c, d, u.x), u.y);
}

// Distance to the nearest of a jittered point per cell (cellular / Voronoi noise): 0 at a point, about 1 between them.
float worley(float2 p)
{
    int2 i = int2(floor(p));
    FP_PRECISE float2 f = p - floor(p);
    float best = 8.0;
    for (int y = -1; y <= 1; y++)
    {
        for (int x = -1; x <= 1; x++)
        {
            float2 o = float2(hashCell(i.x + x, i.y + y, 21), hashCell(i.x + x, i.y + y, 22));
            float2 d = float2(float(x), float(y)) + o - f;
            best = min(best, dot(d, d));
        }
    }
    return sqrt(best);
}

// Fractal noise with a different texture: sharp ridges.
float ridged(float2 p)
{
    float v = 0.0;
    float amp = 0.5;
    for (int i = 0; i < 4; i++)
    {
        v += amp * (1.0 - abs(gnoise(p) * 2.0));
        p = p * 2.0 + float2(5.0, 11.0);
        amp *= 0.5;
    }
    return v;
}

// Smooth pulse 0..1: 1 at `centre`, falling to 0 at +-`width`.
float pulse(float x, float centre, float width)
{
    return saturate(1.0 - abs(x - centre) / max(width, 1e-4));
}
