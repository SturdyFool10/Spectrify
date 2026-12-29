//! name Lava lamp
//! description Soft blobs of colour rising and merging, like a lava lamp.
//! param speed float 0.25 0 2
//! param blobs int 5 1 8
//! param size float 0.22 0.05 0.6 "Blob radius (fraction of the canvas height)"
//! param color color 1 0.25 0.05
//! param background color 0.08 0.0 0.25
float4 effect(Sample s)
{
    float2 p = (s.uv - 0.5) * float2(aspect(), 1.0);
    float d = 10.0;
    for (int i = 0; i < 8; i++)
    {
        if (i >= p_blobs())
            break;
        float fi = float(i);
        float2 c = float2(sin(time() * p_speed() * (0.7 + 0.23 * fi) + fi * 2.1) * 0.45 * aspect(), sin(time() * p_speed() * (0.9 + 0.17 * fi) + fi * 1.3) * 0.38);
        d = smin(d, sdCircle(p - c, p_size()), 0.18);
    }
    float body = fillSdf(d, 0.05);
    float glow = saturate(1.0 - d * 2.5) * 0.35;
    return float4(saturate(lerp(p_background(), p_color(), body) + p_color() * glow * (1.0 - body)), 1.0);
}
