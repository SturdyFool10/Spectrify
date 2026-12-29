//! name Gradient
//! description A two-colour gradient across the canvas, optionally scrolling.
//! param from color 0 0.2 1
//! param to color 1 0 0.8
//! param angle float 0 0 360 "Direction in degrees"
//! param scroll float 0.0 -2 2 "Canvas widths per second"
//! param mirror bool true "When scrolling, go there and back so there is no seam"
float4 effect(Sample s)
{
    float x = along(s, p_angle()) + time() * p_scroll();
    // Still: a plain from -> to ramp that holds at both ends. Scrolling: it must wrap, optionally as a triangle
    // wave so there is no seam.
    float t = saturate(x);
    if (p_scroll() != 0.0)
        t = p_mirror() ? abs(frac(x * 0.5) * 2.0 - 1.0) : frac(x);
    return float4(lerp(p_from(), p_to(), t), 1.0);
}
