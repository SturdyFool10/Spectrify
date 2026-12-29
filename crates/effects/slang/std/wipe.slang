//! name Colour wipe
//! description A colour sweeping across the canvas and replacing the last, one after another.
//! param speed float 0.4 -3 3 "Wipes per second"
//! param angle float 0 0 360
//! param softness float 0.03 0 0.5 "Edge softness (fraction of the canvas)"
//! param saturation float 1 0 1
float4 effect(Sample s)
{
    float t = time() * p_speed();
    float cyc = floor(t);
    FP_PRECISE float f = t - cyc;
    float x = along(s, p_angle());
    float front = lerp(-p_softness(), 1.0 + p_softness(), f);
    float edge = smoothstep(front - p_softness(), front + 1e-4, x);
    float3 now = hsv(hash1(float2(cyc, 3.0)), p_saturation(), 1.0);
    float3 before = hsv(hash1(float2(cyc - 1.0, 3.0)), p_saturation(), 1.0);
    return float4(lerp(now, before, edge), 1.0);
}
