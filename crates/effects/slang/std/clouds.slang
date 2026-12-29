//! name Clouds
//! description Drifting fractal noise in two colours: smoke, clouds or lava depending on the colours.
//! param color1 color 0.05 0.05 0.2
//! param color2 color 0.9 0.8 1
//! param scale float 1.5 0.1 10 "Cloud size"
//! param speed float 0.08 0 1
//! param contrast float 1.4 0.3 4
float4 effect(Sample s)
{
    float2 p = s.pos / max(viewSize().y, 1e-3) * p_scale() * 3.0;
    float t = time() * p_speed();
    float n = fbm(p + float2(t, t * 0.6)) + 0.35 * fbm(p * 2.3 - float2(t * 1.4, 0.0));
    float v = saturate((n / 1.35 - 0.5) * p_contrast() + 0.5);
    return float4(lerp(p_color1(), p_color2(), v), 1.0);
}
