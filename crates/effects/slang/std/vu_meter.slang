//! name VU meter
//! description The canvas fills from one side to the other with the loudness, green to red, with a peak marker.
//! audio
//! param gain float 1.5 0.2 5
//! param angle float 0 0 360 "Direction the meter fills"
float4 effect(Sample s)
{
    Audio a = audio();
    float x = along(s, p_angle());
    float level = saturate(a.level * p_gain());
    float peak = saturate(a.peak * p_gain());
    float3 c = float3(0.0, 0.0, 0.0);
    if (x <= level)
        c = hsv(0.33 * (1.0 - saturate(x)), 1.0, 1.0);
    else if (peak > 0.02 && abs(x - peak) < 0.03)
        c = float3(1.0, 1.0, 1.0);
    return float4(c, 1.0);
}
