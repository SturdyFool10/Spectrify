//! name Sound rainbow
//! description A rainbow whose brightness follows the music and whose hue jumps ahead on beats.
//! audio
//! param speed float 0.08 -1 1
//! param scale float 1 0.1 6
//! param angle float 0 0 360
//! param floor float 0.12 0 1 "Brightness in silence"
float4 effect(Sample s)
{
    Audio a = audio();
    float h = along(s, p_angle()) * p_scale() - time() * p_speed() - a.beatEnv * 0.12;
    float v = lerp(p_floor(), 1.0, saturate(a.level * 1.6 + a.beatEnv * 0.4));
    return float4(hsv(h, 1.0, v), 1.0);
}
