//! name Equalizer colour
//! description Bass, mids and treble mixed into red, green and blue; bass leans to one side and treble to the other.
//! audio
//! param gain float 1.5 0.2 5
//! param angle float 0 0 360 "Direction from the bass side to the treble side"
//! param floor float 0.02 0 0.3 "Dim glow kept in silence"
float4 effect(Sample s)
{
    Audio a = audio();
    float x = saturate(along(s, p_angle()));
    float r = a.bass * p_gain() * (1.4 - 0.8 * x);
    float g = a.mids * p_gain() * (1.0 - 0.8 * abs(x - 0.5) * 2.0 + 0.2);
    float b = a.treble * p_gain() * (0.6 + 0.8 * x);
    return float4(saturate(float3(r, g, b) + p_floor() * float3(0.2, 0.2, 0.3)), 1.0);
}
