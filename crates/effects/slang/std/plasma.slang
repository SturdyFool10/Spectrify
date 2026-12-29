//! name Plasma
//! description Flowing overlapping sine fields mapped to colour.
//! param speed float 0.5 0 4
//! param scale float 1 0.2 6
//! param saturation float 1 0 1
float4 effect(Sample s)
{
    float2 size = viewSize();
    float2 p = s.uv * size / max(max(size.x, size.y), 1e-4) * p_scale() * 6.0;
    float t = time() * p_speed();
    float v = sin(p.x + t) + sin(p.y * 1.3 - t * 1.1) + sin((p.x + p.y) * 0.7 + t * 0.6) + sin(length(p - 3.0) + t);
    return float4(hsv(v * 0.125 + 0.5 + t * 0.03, p_saturation(), 1.0), 1.0);
}
