//! name Comet
//! description A head racing across the canvas with a fading tail, wrapping round.
//! param color color 1 0.9 0.6
//! param background color 0 0 0
//! param speed float 0.4 -3 3 "Passes per second"
//! param tail float 0.35 0.02 1 "Tail length (fraction of the canvas)"
//! param angle float 0 0 360
float4 effect(Sample s)
{
    float head = frac(time() * p_speed());
    float behind = frac(head - along(s, p_angle()));
    float v = saturate(1.0 - behind / p_tail());
    return float4(lerp(p_background(), p_color(), v * v), 1.0);
}
