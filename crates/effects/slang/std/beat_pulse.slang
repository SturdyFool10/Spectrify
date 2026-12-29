//! name Beat pulse
//! description A ring bursts out from a point on every beat and fades.
//! audio
//! param color color 1 0.2 0.6
//! param rainbow bool true "Shift the hue with time instead of using the colour"
//! param center point 0 0 "Where it is centred, in canvas units: drag its marker on the canvas"
//! param width float 0.18 0.03 1 "Ring thickness"
//! param glow float 0.35 0 1 "Whole-canvas flash on the beat"
float4 effect(Sample s)
{
    Audio a = audio();
    float2 size = viewSize();
    float d = length(s.pos - p_center()) / max(max(size.x, size.y), 1e-4);
    float radius = (1.0 - a.beatEnv) * 0.9;
    float ring = pulse(d, radius, p_width()) * a.beatEnv;
    float3 base = p_rainbow() ? hsv(time() * 0.07, 0.85, 1.0) : p_color();
    return float4(base * saturate(ring + a.beatEnv * a.beatEnv * p_glow()), 1.0);
}
