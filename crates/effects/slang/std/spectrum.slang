//! name Spectrum
//! description Frequency bars across the canvas (low frequencies first). On a flat canvas such as a single strip it becomes per-LED intensity.
//! audio
//! param gain float 1.2 0.2 4
//! param angle float 0 0 360 "Direction the spectrum runs along"
//! param mode int 0 0 2 "0 = auto, 1 = bars, 2 = intensity"
float4 effect(Sample s)
{
    float x = saturate(along(s, p_angle()));
    float v = saturate(bandAt(x) * p_gain());
    float2 size = viewSize();
    bool flat = min(size.x, size.y) / max(max(size.x, size.y), 1e-4) < 0.15;
    int mode = p_mode();
    bool bars = mode == 1 || (mode == 0 && !flat);
    float h = saturate(along(s, p_angle() + 90.0));
    float lit = bars ? (h <= v ? 1.0 : 0.0) : v;
    return float4(hsv(0.66 * (1.0 - x), 1.0, lit), 1.0);
}
