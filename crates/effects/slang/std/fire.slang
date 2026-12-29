//! name Fire
//! description Flames rising along a direction; the base is hottest.
//! param angle float 90 0 360 "Direction the flames rise (90 = up)"
//! param speed float 0.9 0.1 4
//! param scale float 3 0.5 10 "Flame size"
//! param height float 0.85 0.2 2 "How far the flames reach"
float4 effect(Sample s)
{
    float h = along(s, p_angle());
    float across = along(s, p_angle() + 90.0);
    float n = fbm(float2(across * p_scale() * 1.7, h * p_scale() - time() * p_speed()));
    float heat = saturate(n * 1.5 - h / p_height() + 0.35);
    float3 c = float3(saturate(heat * 3.0), saturate(heat * 3.0 - 1.0), saturate(heat * 3.0 - 2.0));
    return float4(c, 1.0);
}
